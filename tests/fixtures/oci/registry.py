"""Hermetic TLS distribution registry backed by a pinned rootfs fixture."""

import contextlib
import gzip
import hashlib
import http.server
import json
import re
import shutil
import ssl
import subprocess
import threading
from pathlib import Path

from tests.fixtures.oci.layout_registry import layout_registry
from tests.fixtures.oci.prepare_redis import native_pin

__all__ = ["layout_registry"]

FIXTURES = Path(__file__).parent
IMAGE = FIXTURES.parents[2] / "cache/target/tests/redis-image"


def _listed(section: str, key: str) -> set[str]:
    """The selectors an earlier grant wrote under `[images] <key>`. Only those:
    `catalog` and `catalog_ca` are quoted too, and are not selectors."""
    found = re.search(rf"^{key} = \[(.*)\]$", section, re.MULTILINE)
    return set(re.findall(r'"([^"]+)"', found.group(1))) if found else set()


def _grant(
    home: Path, sources: set[str], admit: set[str], *, catalog=None, certificate=None
) -> None:
    """Add selectors to the service's own `[images]` policy in settings.toml,
    keeping what earlier grants listed."""
    path = home / "settings.toml"
    text = path.read_text() if path.exists() else ""
    section = text.split("[images]", 1)[-1] if "[images]" in text else ""
    sources |= _listed(section, "sources")
    admit |= _listed(section, "admit")

    def listed(names: set[str]) -> str:
        return ", ".join(f'"{name}"' for name in sorted(names))

    if catalog is not None:
        catalog_config = f'catalog = "{catalog}"\ncatalog_ca = "{certificate}"\n'
    else:
        catalog_config = "\n".join(
            line for line in section.splitlines() if line.startswith(("catalog =", "catalog_ca ="))
        )
        catalog_config = catalog_config + "\n" if catalog_config else "catalog = false\n"
    block = f"[images]\nsources = [{listed(sources)}]\nadmit = [{listed(admit)}]\n{catalog_config}"
    text = re.sub(r"\[images\]\n(?:[^\[\n][^\n]*\n)*", "", text)
    path.write_text(text + ("\n" if text and not text.endswith("\n") else "") + block)


def grant_image(home: Path, reference: str) -> None:
    """Allow the test registry as an image source and admit everything it serves.

    A whole-registry grant. The service refuses any image its `[images]` policy
    does not name (the catalog aside); a test's registry is a fresh localhost
    port. Product sessions use `grant_exact`; this broad form is for the
    admission tests and the fixtures that predate them.
    """
    authority = reference.split("/", 1)[0]
    _grant(home, {authority}, {authority})


def grant_exact(home: Path, reference: str, *, catalog=None, certificate=None) -> None:
    """Allow exactly one image: its repository as a source, that repository at
    that digest as the one image admitted. `reference` must carry its digest."""
    repository, separator, digest = reference.partition("@")
    if not separator or not digest.startswith("sha256:"):
        raise ValueError(f"an exact grant needs a digest reference, not {reference}")
    _grant(home, {repository}, {reference}, catalog=catalog, certificate=certificate)


@contextlib.contextmanager
def registry(directory, *, image_config=None, image="redis", artifacts=None, before_response=None):
    pin = native_pin(image=image)
    metadata = json.loads((IMAGE / f"{image}-image.json").read_text())
    assert all(metadata[key] == value for key, value in pin.items())
    archive = (IMAGE / f"{image}-rootfs.tar.gz").read_bytes()
    assert hashlib.sha256(archive).hexdigest() == metadata["archive_sha256"]
    diff_id = hashlib.sha256(gzip.decompress(archive)).hexdigest()
    blobs = {}

    def blob(data, kind):
        digest = "sha256:" + hashlib.sha256(data).hexdigest()
        blobs[digest] = data
        return {"mediaType": kind, "digest": digest, "size": len(data)}

    config = json.dumps(
        {
            "architecture": pin["platform"].split("/")[1],
            "os": "linux",
            "config": image_config or json.loads((FIXTURES / f"{image}-config.json").read_text()),
            "rootfs": {"type": "layers", "diff_ids": ["sha256:" + diff_id]},
        },
        sort_keys=True,
    ).encode()
    media = "application/vnd.oci.image.manifest.v1+json"
    manifest = json.dumps(
        {
            "schemaVersion": 2,
            "mediaType": media,
            "config": blob(config, "application/vnd.oci.image.config.v1+json"),
            "layers": [blob(archive, "application/vnd.oci.image.layer.v1.tar+gzip")],
        },
        sort_keys=True,
    ).encode()
    with serve(directory, image, manifest, media, blobs.get, artifacts, before_response=before_response) as served:
        yield served


CATALOG_MEDIA = "application/vnd.capsem.catalog.v1+json"
OCI_MANIFEST = "application/vnd.oci.image.manifest.v1+json"
OCI_EMPTY = "application/vnd.oci.empty.v1+json"
IMAGE_VERSION_MEDIA = "application/vnd.capsem.image-versions.v1+json"


def publish_catalog(artifacts, repository, tag, entries, channel="stable", *, software_versions=None):
    """Publish an image catalog into a served registry's `artifacts` as
    `repository:tag`, shaped as the image workflow pushes it: an OCI manifest
    with one catalog layer and an optional version metadata config.
    Returns the catalog version's manifest digest."""
    document = json.dumps(
        {"schema_version": 1, "channel": channel, "entries": entries}, sort_keys=True
    ).encode()

    def descriptor(data, kind):
        return {
            "mediaType": kind,
            "digest": "sha256:" + hashlib.sha256(data).hexdigest(),
            "size": len(data),
        }

    config = b"{}"
    config_type = OCI_EMPTY
    if software_versions is not None:
        config = json.dumps({"schema_version": 1, "versions": software_versions}, sort_keys=True).encode()
        config_type = IMAGE_VERSION_MEDIA
    manifest = json.dumps(
        {
            "schemaVersion": 2,
            "mediaType": OCI_MANIFEST,
            "artifactType": CATALOG_MEDIA,
            "config": descriptor(config, config_type),
            "layers": [descriptor(document, CATALOG_MEDIA)],
        },
        sort_keys=True,
    ).encode()
    for data, kind in ((document, CATALOG_MEDIA), (config, config_type)):
        path = f"/v2/{repository}/blobs/{descriptor(data, kind)['digest']}"
        artifacts[path] = (data, "application/octet-stream")
    artifacts[f"/v2/{repository}/manifests/{tag}"] = (manifest, OCI_MANIFEST)
    return "sha256:" + hashlib.sha256(manifest).hexdigest()


@contextlib.contextmanager
def serve(directory, image, manifest, media, fetch, artifacts=None, *, before_response=None):
    """A TLS registry on localhost serving one manifest and the blobs `fetch`
    finds; yields (pinned reference, CA certificate, requested paths).

    `artifacts` maps further paths to (body, media type) and is read on every
    request, so a test can publish into it once it knows the registry's
    address (see `publish_catalog`). `before_response` can hold a real request
    at an explicit upstream handshake for cancellation acceptance."""
    artifacts = {} if artifacts is None else artifacts
    digest = "sha256:" + hashlib.sha256(manifest).hexdigest()
    requests = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def handle(self):
            with contextlib.suppress(BrokenPipeError, ConnectionResetError, ssl.SSLEOFError):
                super().handle()

        def do_GET(self):
            requests.append(self.path)
            if before_response is not None:
                before_response(self.path)
            if self.path in artifacts:
                body, kind = artifacts[self.path]
            elif self.path == "/v2/":
                body, kind = b"{}", "application/json"
            elif self.path.startswith(f"/v2/library/{image}/manifests/"):
                body, kind = manifest, media
                # An index names its platform manifests by digest.
                wanted = self.path.rsplit("/", 1)[1]
                if wanted != digest and wanted.startswith("sha256:"):
                    body = fetch(wanted)
                    kind = json.loads(body)["mediaType"] if body else kind
            elif self.path.startswith(f"/v2/library/{image}/blobs/"):
                body, kind = (
                    fetch(self.path.rsplit("/", 1)[1]),
                    "application/octet-stream",
                )
            else:
                body, kind = None, "application/json"
            self.send_response(200 if body is not None else 404)
            body = body or b""
            self.send_header("Content-Type", kind)
            self.send_header(
                "Content-Length", str(body.stat().st_size if isinstance(body, Path) else len(body))
            )
            self.send_header(
                "Docker-Content-Digest",
                "sha256:" + body.name
                if isinstance(body, Path)
                else "sha256:" + hashlib.sha256(body).hexdigest(),
            )
            self.end_headers()
            if isinstance(body, Path):
                with body.open("rb") as source:
                    shutil.copyfileobj(source, self.wfile, 1 << 20)
            else:
                self.wfile.write(body)

        def log_message(self, format, *args):
            pass

    certificate, key = directory / "registry.pem", directory / "registry.key"
    leaf, leaf_key, csr = (
        directory / "server.pem",
        directory / "server.key",
        directory / "server.csr",
    )
    config_path = directory / "openssl.cnf"
    # The CA must not share the leaf's name. With both `CN=localhost` a strict
    # verifier takes the leaf for self-issued and never chains it to the CA:
    # OpenSSL says "self-signed certificate", rustls `UnknownIssuer`, and only
    # macOS curl accepted it.
    config_path.write_text(
        "[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=Capsem test registry CA\n[ext]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\nsubjectKeyIdentifier=hash\n[server]\nsubjectAltName=IP:127.0.0.1,DNS:localhost\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always\n"
    )
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-config",
            str(config_path),
            "-keyout",
            str(key),
            "-out",
            str(certificate),
        ],
        check=True,
        capture_output=True,
        timeout=15,
    )
    subprocess.run(
        [
            "openssl",
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            "/CN=localhost",
            "-keyout",
            str(leaf_key),
            "-out",
            str(csr),
        ],
        check=True,
        capture_output=True,
        timeout=15,
    )
    subprocess.run(
        [
            "openssl",
            "x509",
            "-req",
            "-in",
            str(csr),
            "-CA",
            str(certificate),
            "-CAkey",
            str(key),
            "-set_serial",
            "1",
            "-days",
            "1",
            "-extfile",
            str(config_path),
            "-extensions",
            "server",
            "-out",
            str(leaf),
        ],
        check=True,
        capture_output=True,
        timeout=15,
    )
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(leaf, leaf_key)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    reference = f"127.0.0.1:{server.server_port}/library/{image}@{digest}"
    try:
        yield reference, certificate, requests
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=5)
        assert not worker.is_alive()
