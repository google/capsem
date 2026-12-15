import ssl
import subprocess
import urllib.error
import urllib.request
from pathlib import Path

import pytest
from capsem_builder.release.tools.release_fixture_server import (
    FIXTURE_TLS_DIR_ENV,
    ReleaseFixtureTLS,
    serve_release_root,
)
from helpers.update_release import _serve_manifest_release


def test_loopback_release_fixture_uses_certificate_hostname_and_serves_exact_bytes(
    tmp_path: Path,
    monkeypatch,
):
    root = tmp_path / "public"
    root.mkdir()
    (root / "manifest.json").write_bytes(b'{"fixture":true}\n')
    certificate = tmp_path / "certificate.pem"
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
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
            "-keyout",
            str(tmp_path / "private-key.pem"),
            "-out",
            str(certificate),
        ],
        check=True,
        capture_output=True,
    )
    (tmp_path / "hostname").write_text("localhost\n")
    fixture = ReleaseFixtureTLS.from_directory(tmp_path)
    trusted = ssl.create_default_context(cafile=str(certificate))
    with serve_release_root(root, tls=fixture) as base:
        assert base.startswith("https://localhost:")
        with urllib.request.urlopen(
            base + "/manifest.json", context=trusted, timeout=5
        ) as response:
            assert response.read() == (root / "manifest.json").read_bytes()
        with pytest.raises(urllib.error.URLError) as rejected:
            urllib.request.urlopen(base + "/manifest.json", timeout=5)
        assert isinstance(rejected.value.reason, ssl.SSLCertVerificationError)

    monkeypatch.setenv(FIXTURE_TLS_DIR_ENV, str(tmp_path))
    with _serve_manifest_release(lambda base: {"/manifest.json": base.encode()}) as (
        base,
        requests,
    ):
        assert base.startswith("https://localhost:")
        with urllib.request.urlopen(
            base + "/manifest.json", context=trusted, timeout=5
        ) as response:
            assert response.read() == base.encode()
        assert requests == ["/manifest.json"]


def test_release_fixture_rejects_url_syntax_in_hostname(tmp_path: Path):
    (tmp_path / "hostname").write_text("user@localhost:1234\n")
    with pytest.raises(ValueError, match="fixture hostname"):
        ReleaseFixtureTLS.from_directory(tmp_path)
