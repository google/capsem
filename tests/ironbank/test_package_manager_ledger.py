"""Ironbank black-box package-manager ledger tests."""

from __future__ import annotations

import contextlib
import functools
import hashlib
import http.server
import json
import os
import re
import sqlite3
import textwrap
import threading
import time
import uuid
from pathlib import Path

import pytest
from helpers.body_archive import session_archive
from helpers.debug_session import WORKSPACE, debug_session
from helpers.mock_server import start_mock_server, stop_process
from helpers.service import (
    ServiceInstance,
    exec_output_text,
    vm_name,
    vm_session_db_path,
)
from helpers.session_ledger import open_session_ledger, stop_session_for_ledger_read

PROJECT_ROOT = Path(__file__).resolve().parents[2]
#: The image's user (uid 1000) as the VM's audit ledger sees it: the
#: workload's user namespace maps container 0 to VM 100000.
WORKLOAD_UID = 101000

pytestmark = pytest.mark.integration


class _QuietAptHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format: str, *args: object) -> None:
        return


def _write_apt_repository(root: Path) -> None:
    """Write the smallest valid two-architecture Debian repository."""
    release_root = root / "debian/dists/stable"
    package_paths = [
        release_root / f"main/binary-{arch}/Packages" for arch in ("all", "amd64", "arm64")
    ]
    for package_path in package_paths:
        package_path.parent.mkdir(parents=True, exist_ok=True)
        package_path.write_bytes(b"")
    hashes = [
        f" {hashlib.sha256(path.read_bytes()).hexdigest()} {path.stat().st_size} "
        f"{path.relative_to(release_root)}"
        for path in package_paths
    ]
    (release_root / "Release").write_text(
        "\n".join(
            [
                "Origin: Capsem",
                "Label: Capsem Hermetic APT Fixture",
                "Suite: stable",
                "Codename: stable",
                "Date: Sat, 01 Aug 2026 00:00:00 +0000",
                "Architectures: amd64 arm64",
                "Components: main",
                "Description: Loopback-only IronBank package-manager fixture",
                "SHA256:",
                *hashes,
                "",
            ]
        ),
        encoding="utf-8",
    )


@contextlib.contextmanager
def _serve_apt_repository(root: Path):
    _write_apt_repository(root)
    handler = functools.partial(_QuietAptHandler, directory=str(root))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"127.0.0.1:{server.server_address[1]}"
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


def _connect_session_db(service: ServiceInstance, session_id: str) -> sqlite3.Connection:
    db_path = vm_session_db_path(service.tmp_dir, service.client(), session_id)
    conn = open_session_ledger(db_path)
    conn.row_factory = sqlite3.Row
    return conn


def _eventually(fetch, predicate, *, timeout_s: float = 15.0, interval_s: float = 0.25):
    deadline = time.monotonic() + timeout_s
    last = None
    while time.monotonic() < deadline:
        last = fetch()
        if predicate(last):
            return last
        time.sleep(interval_s)
    assert predicate(last), f"condition not met before timeout; last={last!r}"
    return last


def _assert_ledger_id(value: object) -> None:
    assert isinstance(value, str)
    assert re.fullmatch(r"[0-9a-f]{12}", value), value




#: The package managers an application brings run in its workload: Node,
#: npm/npx, pip and uv come from capsem-debug, which the VM runtime does not
#: carry. Every path is under the session workspace, the one place a workload
#: may write besides its declared volumes.
WORKLOAD_WORK = "ironbank-package-probe"


def _workload_probe_script() -> str:
    return textwrap.dedent(
        r'''
        #!/usr/bin/env bash
        set -euo pipefail

        work="$1"
        rm -rf "$work"
        mkdir -p "$work"/{wheels,npm/bin,zstd}
        printf 'ironbank-package-bytes\n' > "$work/payload.txt"

        node - "$work/payload.txt" <<'JS'
        const fs = require("fs");
        const value = fs.readFileSync(process.argv[2], "utf8").trim();
        console.log("IRONBANK:node:" + value.toUpperCase());
        JS

        python3 - "$work/wheels" <<'PY'
        import sys
        import textwrap
        import zipfile
        from pathlib import Path

        root = Path(sys.argv[1])

        def wheel(distribution, module, source):
            version = "0.1.0"
            normalized = distribution.replace("-", "_")
            dist_info = f"{normalized}-{version}.dist-info"
            wheel_path = root / f"{normalized}-{version}-py3-none-any.whl"
            files = {
                f"{module}/__init__.py": textwrap.dedent(source).lstrip(),
                f"{dist_info}/METADATA": (
                    "Metadata-Version: 2.1\n"
                    f"Name: {distribution}\n"
                    f"Version: {version}\n"
                ),
                f"{dist_info}/WHEEL": (
                    "Wheel-Version: 1.0\n"
                    "Generator: ironbank\n"
                    "Root-Is-Purelib: true\n"
                    "Tag: py3-none-any\n"
                ),
            }
            record = [f"{name},," for name in files]
            record.append(f"{dist_info}/RECORD,,")
            files[f"{dist_info}/RECORD"] = "\n".join(record) + "\n"
            with zipfile.ZipFile(wheel_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
                for name, data in files.items():
                    zf.writestr(name, data)

        wheel(
            "ironbank-pip-pkg",
            "ironbank_pip_pkg",
            """
            def answer():
                return 42
            """,
        )
        wheel(
            "ironbank-uv-pkg",
            "ironbank_uv_pkg",
            """
            def marker():
                return "uv:ironbank"
            """,
        )
        PY

        /usr/bin/python3 -m venv "$work/pip-venv"
        "$work/pip-venv/bin/pip" install --no-index "$work/wheels/ironbank_pip_pkg-0.1.0-py3-none-any.whl" >"$work/pip.log" 2>&1
        "$work/pip-venv/bin/python" - <<'PY'
        import ironbank_pip_pkg
        print(f"IRONBANK:pip:{ironbank_pip_pkg.answer()}")
        PY

        uv venv -q --python /usr/bin/python3 "$work/uv-venv"
        uv pip install --python "$work/uv-venv/bin/python" --no-index "$work/wheels/ironbank_uv_pkg-0.1.0-py3-none-any.whl" >"$work/uv.log" 2>&1
        "$work/uv-venv/bin/python" - <<'PY'
        import ironbank_uv_pkg
        print(f"IRONBANK:uv:{ironbank_uv_pkg.marker()}")
        PY

        cat > "$work/npm/package.json" <<'JSON'
        {"name":"ironbank-npm-pkg","version":"0.1.0","bin":{"ironbank-npm-pkg":"bin/cli.js"}}
        JSON
        cat > "$work/npm/bin/cli.js" <<'JS'
        #!/usr/bin/env node
        console.log("IRONBANK:npm:npm:realm")
        JS
        chmod 755 "$work/npm/bin/cli.js"
        npm install -g "file:$work/npm" >"$work/npm.log" 2>&1
        ironbank-npm-pkg
        npx_output="$(npx --yes --package "file:$work/npm" ironbank-npm-pkg)"
        npx_marker="$(printf '%s\n' "$npx_output" | sed -n 's/^IRONBANK:npm://p')"
        test -n "$npx_marker"
        printf 'IRONBANK:npx:%s\n' "$npx_marker"

        zstd -q -f "$work/payload.txt" -o "$work/zstd/payload.txt.zst"
        zstd -q -d -f "$work/zstd/payload.txt.zst" -o "$work/zstd/payload.roundtrip.txt"
        cmp "$work/payload.txt" "$work/zstd/payload.roundtrip.txt"
        printf 'IRONBANK:zstd:roundtrip\n'

        printf 'IRONBANK:complete:node+npm+npx+pip+uv+zstd\n'
        '''
    ).lstrip()


#: apt is the VM's own package manager, and the runtime carries it: dpkg owns
#: the VM's root, which a workload's read-only root never is.
VM_WORK = "ironbank-apt-probe"


def _vm_apt_probe_script() -> str:
    return textwrap.dedent(
        r'''
        #!/usr/bin/env bash
        set -euo pipefail

        work="$1"
        rm -rf "$work"
        mkdir -p "$work"/{deb/DEBIAN,deb/usr/local/bin}
        printf 'ironbank-package-bytes\n' > "$work/payload.txt"

        cat > "$work/deb/DEBIAN/control" <<'EOF'
        Package: ironbank-apt-tool
        Version: 0.1.0
        Section: utils
        Priority: optional
        Architecture: all
        Maintainer: Capsem Ironbank <ironbank@capsem.local>
        Description: Hermetic apt package-manager probe
        EOF
        cat > "$work/deb/usr/local/bin/ironbank-apt-tool" <<'SH'
        #!/bin/sh
        printf 'IRONBANK:apt:apt:'
        tr '[:upper:]' '[:lower:]' < "$1" | tr -d '\n'
        printf '\n'
        SH
        chmod 755 "$work/deb/usr/local/bin/ironbank-apt-tool"
        dpkg-deb --build "$work/deb" "$work/ironbank-apt-tool.deb" >/tmp/ironbank-dpkg.log 2>&1
        apt-get install -y -qq "$work/ironbank-apt-tool.deb" >/tmp/ironbank-apt.log 2>&1
        ironbank-apt-tool "$work/payload.txt"

        apt_arch="$(dpkg --print-architecture)"
        mkdir -p "$work/apt-lists/partial"
        printf 'deb [trusted=yes arch=%s] http://deb.debian.org/debian stable main\n' \
          "$apt_arch" > "$work/hermetic.sources.list"
        apt-get \
          -o Dir::Etc::sourcelist="$work/hermetic.sources.list" \
          -o Dir::Etc::sourceparts="-" \
          -o Dir::State::lists="$work/apt-lists" \
          -o Acquire::Languages=none \
          -o Acquire::Check-Valid-Until=false \
          -o Acquire::Check-Date=false \
          update \
          >/tmp/ironbank-remote-apt-update.log 2>&1
        if grep -E 'Certificate verification failed|No system certificates available' /tmp/ironbank-remote-apt-update.log; then
          cat /tmp/ironbank-remote-apt-update.log
          exit 1
        fi
        printf 'IRONBANK:remote-apt:update\n'
        printf 'IRONBANK:complete:apt\n'
        '''
    ).lstrip()


def _upload(client, session_id: str, name: str, script: str) -> dict:
    data = script.encode()
    upload = client.post_bytes(f"/vms/{session_id}/files/content?path={name}", data, timeout=30)
    assert upload == {
        "success": True,
        "size": len(data),
        "vm_path": f"/root/{name}",
        "container_path": f"{WORKSPACE}/{name}",
    }, upload
    return upload


def _exec(client, session_id: str, command: str, target: str | None) -> str:
    body = {"command": command, "timeout_secs": 260}
    if target is not None:
        body["target"] = target
    response = client.post(f"/vms/{session_id}/exec", body, timeout=290)
    assert response is not None
    assert response["exit_code"] == 0, response
    stdout = exec_output_text(response)
    output = stdout + exec_output_text(response, "stderr")
    assert "No space left on device" not in output
    assert "Permission denied" not in output
    assert "externally-managed" not in output.lower()
    return stdout


def test_package_managers_pay_their_ledger_debt_blackbox(tmp_path):

    service = ServiceInstance()
    session_id = vm_name("ironbank-pkg")
    suffix = uuid.uuid4().hex[:8]
    workload_script = f"ironbank-package-probe-{suffix}.sh"
    vm_script = f"ironbank-apt-probe-{suffix}.sh"
    workload_command = f"bash {WORKSPACE}/{workload_script} {WORKSPACE}/{WORKLOAD_WORK}"
    vm_command = f"bash /root/{vm_script} /root/{VM_WORK}"
    fixture_stack = contextlib.ExitStack()
    mock_proc = None
    client = None
    old_corp_config = os.environ.get("CAPSEM_CORP_CONFIG")
    try:
        apt_addr = fixture_stack.enter_context(
            _serve_apt_repository(service.tmp_dir / "apt-repository")
        )
        mock_proc, ready = start_mock_server(
            request_log=service.tmp_dir / "package-manager-upstream.jsonl"
        )
        corp_path = service.tmp_dir / "corp.toml"
        corp_path.write_text(
            textwrap.dedent(
                f"""
                refresh_policy = "24h"

                [network.dns]
                upstreams = [{json.dumps(ready["dns_udp_addr"])}]

                [network.upstream_overrides."deb.debian.org:80"]
                dial = {json.dumps(apt_addr)}
                protocol = "http"
                """
            ).strip()
            + "\n",
            encoding="utf-8",
        )
        os.environ["CAPSEM_CORP_CONFIG"] = str(corp_path)
        service.start()
        client = service.client()
        session_id = fixture_stack.enter_context(
            debug_session(service, tmp_path / "registry", session_id)
        )

        _upload(client, session_id, workload_script, _workload_probe_script())
        _upload(client, session_id, vm_script, _vm_apt_probe_script())
        workload_stdout = _exec(client, session_id, workload_command, None)
        vm_stdout = _exec(client, session_id, vm_command, "vm")
        workload_lines = {
            "IRONBANK:node:IRONBANK-PACKAGE-BYTES",
            "IRONBANK:pip:42",
            "IRONBANK:uv:uv:ironbank",
            "IRONBANK:npm:npm:realm",
            "IRONBANK:npx:npm:realm",
            "IRONBANK:zstd:roundtrip",
            "IRONBANK:complete:node+npm+npx+pip+uv+zstd",
        }
        vm_lines = {
            "IRONBANK:apt:apt:ironbank-package-bytes",
            "IRONBANK:remote-apt:update",
            "IRONBANK:complete:apt",
        }
        assert workload_lines <= set(workload_stdout.splitlines()), workload_stdout
        assert vm_lines <= set(vm_stdout.splitlines()), vm_stdout

        conn = _connect_session_db(service, session_id)
        try:
            for command, target, lines in (
                (workload_command, "workload", workload_lines),
                (vm_command, "vm", vm_lines),
            ):
                exec_row = _eventually(
                    lambda command=command: conn.execute(
                        "SELECT * FROM exec_events WHERE command = ? ORDER BY id DESC LIMIT 1",
                        (command,),
                    ).fetchone(),
                    lambda row: row is not None and row["exit_code"] == 0,
                    timeout_s=20,
                )
                _assert_ledger_id(exec_row["event_id"])
                assert exec_row["source"] == "api"
                assert exec_row["target"] == target
                assert exec_row["stdout_bytes"] >= sum(len(line) for line in lines)
                assert "IRONBANK:complete" in exec_row["stdout_preview"]
                assert exec_row["stderr_bytes"] >= 0
                assert exec_row["credential_ref"] is None

            package_audit_rows = _eventually(
                lambda: conn.execute(
                    """
                    SELECT *
                    FROM audit_events
                    WHERE argv LIKE ? OR argv LIKE ?
                    ORDER BY id
                    """,
                    (f"%/{WORKLOAD_WORK}/%", f"%/{VM_WORK}/%"),
                ).fetchall(),
                lambda rows: len(rows) >= 5,
                timeout_s=20,
            )
            (tmp_path / "package-audit.txt").write_text(
                "\n".join(json.dumps(dict(row), default=str) for row in package_audit_rows)
            )
            audit_text = "\n".join(f"{row['exe']} {row['argv']}" for row in package_audit_rows)
            assert "pip install --no-index" in audit_text
            assert "uv pip install" in audit_text
            assert "npm install -g" in audit_text
            assert "apt-get install" in audit_text
            assert "apt-get -o Dir::Etc::sourcelist=" in audit_text
            assert "hermetic.sources.list" in audit_text
            assert "Acquire::Check-Valid-Until=false" in audit_text
            for row in package_audit_rows:
                _assert_ledger_id(row["event_id"])
                assert row["pid"] > 0
                assert row["credential_ref"] is None
                # The VM's apt runs as VM root; the workload's managers run as
                # the image's user, which the user namespace maps above the
                # VM's own ids (container 0 is VM 100000).
                expected_uid = WORKLOAD_UID if f"/{WORKLOAD_WORK}/" in row["argv"] else 0
                assert row["uid"] == expected_uid, dict(row)
            workload_exes = {row["exe"] for row in package_audit_rows if row["uid"] == WORKLOAD_UID}
            assert {"/usr/local/bin/node", "/usr/local/bin/uv"} <= workload_exes, workload_exes

            fs_rows = _eventually(
                lambda: conn.execute(
                    "SELECT * FROM fs_events WHERE path IN (?, ?) OR path LIKE ? ORDER BY id",
                    (workload_script, vm_script, f"{WORKLOAD_WORK}/%"),
                ).fetchall(),
                lambda rows: (
                    len(rows) >= 6
                    and any(row["path"].endswith("package.json") for row in rows)
                    and any(row["path"].endswith(".whl") for row in rows)
                ),
                timeout_s=20,
            )
            paths = {row["path"] for row in fs_rows}
            assert {workload_script, vm_script} <= paths
            assert f"{WORKLOAD_WORK}/payload.txt" in paths
            assert any(path.endswith("package.json") for path in paths)
            assert any(path.endswith(".whl") for path in paths)
            for row in fs_rows[:80]:
                _assert_ledger_id(row["event_id"])
                assert row["path"]
                assert row["name"]
                assert row["directory"]
                assert row["action"] in {
                    "created",
                    "modified",
                    "deleted",
                    "import",
                    "export",
                    "read",
                    "restored",
                }

            remote_net_rows = _eventually(
                lambda: conn.execute(
                    """
                    SELECT *
                    FROM net_events
                    WHERE domain LIKE '%debian.org%'
                    ORDER BY id
                    """
                ).fetchall(),
                lambda rows: len(rows) >= 1,
                timeout_s=30,
            )
            assert any(row["domain"] == "deb.debian.org" for row in remote_net_rows)
            assert any(row["status_code"] and row["status_code"] < 500 for row in remote_net_rows)
            for row in remote_net_rows:
                _assert_ledger_id(row["event_id"])
                assert row["method"] in {"GET", "HEAD"}
                assert row["decision"] == "allowed"
                assert row["credential_ref"] is None

            remote_dns_rows = _eventually(
                lambda: conn.execute(
                    """
                    SELECT *
                    FROM dns_events
                    WHERE qname LIKE '%debian.org%'
                    ORDER BY id
                    """
                ).fetchall(),
                lambda rows: len(rows) >= 1,
                timeout_s=30,
            )
            qnames = {row["qname"].rstrip(".") for row in remote_dns_rows}
            assert any("deb.debian.org" in qname for qname in qnames), qnames
            assert any(
                row["qname"].rstrip(".") == "deb.debian.org"
                and row["qtype"] == 1
                and row["rcode"] == 0
                for row in remote_dns_rows
            ), remote_dns_rows
            for row in remote_dns_rows:
                _assert_ledger_id(row["event_id"])
                assert row["qtype"] in {1, 28, 33, 65}
                assert row["rcode"] in {0, 3}
                assert row["decision"] == "allowed"

            remote_security_rows = conn.execute(
                """
                SELECT *
                FROM security_rule_events
                WHERE event_id IN (
                    SELECT event_id FROM net_events WHERE domain LIKE '%debian.org%'
                    UNION
                    SELECT event_id FROM dns_events WHERE qname LIKE '%debian.org%'
                )
                ORDER BY id
                """
            ).fetchall()
            assert remote_security_rows
            remote_rule_ids = {row["rule_id"] for row in remote_security_rows}
            assert "profiles.rules.default_http" in remote_rule_ids
            assert "profiles.rules.default_dns" in remote_rule_ids
            for row in remote_security_rows:
                assert row["rule_action"] == "allow"
        finally:
            conn.close()

        history = client.get(f"/vms/{session_id}/history?layer=exec&limit=20", timeout=30)
        for command in (workload_command, vm_command):
            assert any(
                row["command"] == command
                and row["exit_code"] == 0
                and "IRONBANK:complete" in (row["stdout_preview"] or "")
                for row in history["commands"]
            ), command

        counts = client.get(f"/vms/{session_id}/history/counts", timeout=30)
        assert counts["exec_count"] >= 2
        assert counts["audit_count"] >= 5

        timeline = client.get(f"/vms/{session_id}/timeline?layers=exec,fs&limit=250", timeout=30)
        timeline_rows = timeline["events"]
        assert {"exec", "fs"} <= {row["layer"] for row in timeline_rows}
        summaries = "\n".join(row["summary"] for row in timeline_rows)
        assert workload_script in summaries
        assert vm_script in summaries
        assert WORKLOAD_WORK in summaries

        stop_session_for_ledger_read(
            client, session_id, vm_session_db_path(service.tmp_dir, client, session_id)
        )
        with contextlib.closing(_connect_session_db(service, session_id)) as conn:
            archive = session_archive(conn)
            for script_name in (workload_script, vm_script):
                security_rows = conn.execute(
                    """
                    SELECT *
                    FROM security_rule_events
                    WHERE event_id IN (
                        SELECT event_id FROM fs_events WHERE path = ?
                    )
                      AND event_type = 'file.import'
                    ORDER BY id
                    """,
                    (script_name,),
                ).fetchall()
                assert security_rows, "package probe upload must be governed by file rule"
                for row in security_rows:
                    assert row["event_type"] == "file.import"
                    assert row["rule_id"] == "profiles.rules.default_file"
                    assert row["rule_action"] == "allow"
                    event_json = archive.security_payload(row["event_id"])
                    assert event_json["file"]["import_name"] == script_name
                    assert event_json["file"]["import_path"] == script_name
                    assert event_json["decision"]["effective"] == "allow"
            for row in remote_security_rows:
                assert archive.security_payload(row["event_id"])["decision"]["effective"] == "allow"
    finally:
        # Deletes the session and stops its registry first.
        fixture_stack.close()
        service.stop()
        stop_process(mock_proc)
        if old_corp_config is None:
            os.environ.pop("CAPSEM_CORP_CONFIG", None)
        else:
            os.environ["CAPSEM_CORP_CONFIG"] = old_corp_config
