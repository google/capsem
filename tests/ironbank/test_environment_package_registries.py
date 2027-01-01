"""Packages install through the registries an environment chose.

Stock `pip install` and `npm install` work and Cargo reaches its index, each
request decided by the rule of the registry that was chosen. A registry nobody
chose gets no such rule, and a rule the environment states itself still
outranks the choice. The registries are a loopback server answering under
their public names.
"""

from __future__ import annotations

import base64
import contextlib
import functools
import hashlib
import http.server
import io
import json
import tarfile
import textwrap
import threading
import zipfile

import pytest
from helpers.image_session import wait_running
from helpers.mock_server import start_mock_server, stop_process
from helpers.service import (
    ServiceInstance,
    exec_output_text,
    vm_name,
    vm_session_db_path,
)
from helpers.session_ledger import open_session_ledger, stop_session_for_ledger_read

from tests.fixtures.oci.layout_registry import layout_registry
from tests.fixtures.oci.pinned_image import debug_image
from tests.fixtures.oci.published_root import ready as prepared_root
from tests.fixtures.oci.registry import grant_exact
from tests.ironbank.kingslanding.test_environment_startup import create, request, save

pytestmark = pytest.mark.integration

PYPI, PYPI_FILES = "pypi.org", "files.pythonhosted.org"
NPM = "registry.npmjs.org"
CARGO_INDEX = "index.crates.io"
NOT_CHOSEN = "deb.debian.org"
HOSTS = (PYPI, PYPI_FILES, NPM, CARGO_INDEX, NOT_CHOSEN)


def _wheel() -> bytes:
    info = "capsem_chosen-1.0.0.dist-info"
    files = {
        "capsem_chosen.py": "ANSWER = 'installed from the chosen index'\n",
        f"{info}/METADATA": "Metadata-Version: 2.1\nName: capsem-chosen\nVersion: 1.0.0\n",
        f"{info}/WHEEL": "Wheel-Version: 1.0\nGenerator: capsem\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
    }
    files[f"{info}/RECORD"] = "".join(f"{name},,\n" for name in [*files, f"{info}/RECORD"])
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w") as archive:
        for name, text in files.items():
            archive.writestr(name, text)
    return output.getvalue()


def _npm_tarball() -> bytes:
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode="w:gz") as archive:
        for name, text in {
            "package/package.json": '{"name":"capsem-chosen","version":"1.0.0","main":"index.js"}',
            "package/index.js": "module.exports = 'installed from the chosen registry';\n",
        }.items():
            member = tarfile.TarInfo(name)
            member.size = len(text)
            archive.addfile(member, io.BytesIO(text.encode()))
    return output.getvalue()


def _published() -> dict[tuple[str, str], tuple[str, bytes]]:
    """What each registry serves, by host and path."""
    wheel, tarball = _wheel(), _npm_tarball()
    wheel_path = "/packages/capsem_chosen-1.0.0-py3-none-any.whl"
    tarball_path = "/capsem-chosen/-/capsem-chosen-1.0.0.tgz"
    link = f"https://{PYPI_FILES}{wheel_path}#sha256={hashlib.sha256(wheel).hexdigest()}"
    integrity = "sha512-" + base64.b64encode(hashlib.sha512(tarball).digest()).decode()
    packument = {
        "name": "capsem-chosen",
        "dist-tags": {"latest": "1.0.0"},
        "versions": {"1.0.0": {
            "name": "capsem-chosen", "version": "1.0.0",
            "dist": {"tarball": f"https://{NPM}{tarball_path}", "integrity": integrity},
        }},
    }
    return {
        (PYPI, "/simple/capsem-chosen/"): (
            "text/html", f'<!DOCTYPE html><a href="{link}">{wheel_path.rsplit("/", 1)[1]}</a>'.encode(),
        ),
        (PYPI_FILES, wheel_path): ("application/octet-stream", wheel),
        (NPM, "/capsem-chosen"): ("application/json", json.dumps(packument).encode()),
        (NPM, tarball_path): ("application/octet-stream", tarball),
        (CARGO_INDEX, "/config.json"): ("application/json", b'{"dl":"https://static.crates.io/crates"}'),
        (NOT_CHOSEN, "/debian/dists/stable/Release"): ("text/plain", b"Suite: stable"),
    }


class _Registries(http.server.BaseHTTPRequestHandler):
    def __init__(self, *args, published, seen, **kwargs):
        self.published, self.seen = published, seen
        super().__init__(*args, **kwargs)

    def log_message(self, format, *args):
        return

    def do_GET(self):
        host = self.headers["Host"].split(":")[0]
        self.seen.append((host, self.command, self.path))
        kind, body = self.published.get((host, self.path), (None, b""))
        self.send_response(200 if kind else 404)
        self.send_header("Content-Type", kind or "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_POST = do_GET


@contextlib.contextmanager
def _registries():
    seen: list[tuple[str, str, str]] = []
    handler = functools.partial(_Registries, published=_published(), seen=seen)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"127.0.0.1:{server.server_address[1]}", seen
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


def _corporate_policy(dns: str, registries: str) -> str:
    """Dial every registry on loopback."""
    policy = textwrap.dedent(
        f"""
        refresh_policy = "24h"

        [network.dns]
        upstreams = [{json.dumps(dns)}]
        """
    )
    for host in HOSTS:
        policy += (
            f'\n[network.upstream_overrides."{host}:443"]\n'
            f'dial = {json.dumps(registries)}\nprotocol = "http"\n'
        )
    return policy


FETCH = """python3 - <<'PY'
import urllib.error, urllib.request
try:
    print(urllib.request.urlopen("https://{host}{path}", data={data}, timeout=30).status)
except urllib.error.HTTPError as refused:
    print(refused.code)
PY"""


def _deciding_rules(service, vm) -> dict[str, set[str]]:
    """The rule that decided each host's requests, from the session's ledger."""
    with contextlib.closing(open_session_ledger(vm_session_db_path(service.tmp_dir, service.client(), vm))) as ledger:
        rules: dict[str, set[str]] = {}
        for domain, rule in ledger.execute("SELECT domain, policy_rule FROM net_events"):
            rules.setdefault(domain, set()).add(rule)
    return rules


def test_packages_install_through_the_registries_an_environment_chose(tmp_path):
    layout = debug_image.ready()
    prepared_root(layout)
    service = ServiceInstance(isolated_corp_config=True)
    mock, ready = start_mock_server(dns_answers="routable")
    try:
        with (
            _registries() as (address, seen),
            layout_registry(tmp_path, layout, debug_image.settings().name) as (image, certificate, _),
        ):
            (service.home_dir / "corp.toml").write_text(_corporate_policy(ready["dns_udp_addr"], address))
            catalog = f"{image.split('/', 1)[0]}/library/catalog:stable"
            grant_exact(service.home_dir, image, catalog=catalog, certificate=certificate)
            service.start()
            chosen = save(service, {
                "name": "chosen-registries",
                "image": {"reference": image},
                "packages": {"allows_package_manager": True, "registries": ["pypi", "npm", "crates"]},
                "access": {"custom": {"read_only": {
                    "name": "Nothing is sent", "action": "block", "match": 'http.method == "POST"',
                }}},
            })
            vm = create(service, chosen, vm_name("chosen-registries"))
            wait_running(service.client(), vm)

            def run(command):
                result = request(service, "POST", f"/vms/{vm}/exec", {"command": command, "timeout_secs": 80})
                assert result["exit_code"] == 0, (exec_output_text(result, "stderr")[:1500], seen)
                return exec_output_text(result).strip()

            run("python3 -m venv /workspace/venv && /workspace/venv/bin/pip install capsem-chosen")
            assert run(
                "/workspace/venv/bin/python -c 'import capsem_chosen; print(capsem_chosen.ANSWER)'"
            ) == "installed from the chosen index"

            run("mkdir -p /workspace/app && cd /workspace/app && npm install capsem-chosen")
            assert run(
                "cd /workspace/app && node -p 'require(\"capsem-chosen\")'"
            ) == "installed from the chosen registry"
            assert {PYPI, PYPI_FILES, NPM} <= {host for host, _, _ in seen}

            def fetch(host, path, data=None):
                return run(FETCH.format(host=host, path=path, data=data))

            assert fetch(CARGO_INDEX, "/config.json") == "200"
            assert fetch(NOT_CHOSEN, "/debian/dists/stable/Release") == "200"
            # The environment's own rule outranks the registry it chose.
            assert fetch(NPM, "/capsem-chosen", b"publish") == "403"
            assert {method for _, method, _ in seen} == {"GET"}, seen

            stop_session_for_ledger_read(
                service.client(), vm, vm_session_db_path(service.tmp_dir, service.client(), vm)
            )
            rules = _deciding_rules(service, vm)
            sent = "environment.access.read_only"
            assert rules[PYPI] == rules[PYPI_FILES] == {"environment.packages.pypi"}, rules
            assert rules[NPM] == {"environment.packages.npm", sent}, rules
            assert rules[CARGO_INDEX] == {"environment.packages.crates"}, rules
            assert rules[NOT_CHOSEN] == {"profiles.rules.default_http"}, rules
    finally:
        try:
            if service.proc is not None:
                for row in service.client().get("/vms/list")["sandboxes"]:
                    service.client().delete(f"/vms/{row['id']}/delete", timeout=60)
        finally:
            service.stop()
            stop_process(mock)
