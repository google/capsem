from __future__ import annotations

import json
import socket
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import pytest
from capsem_builder.release.tools import staging_fixture_tunnel as tunnel

ROOT = Path(__file__).resolve().parents[3]
SERVER = ROOT / "build_system" / "release_site" / "scripts" / "serve-release-test-root.py"


def _wait_for_ready(path: Path, process: subprocess.Popen[str]) -> dict[str, str]:
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        if path.is_file():
            return json.loads(path.read_text(encoding="utf-8"))
        if process.poll() is not None:
            assert process.stderr is not None
            raise AssertionError(f"release fixture server exited early: {process.stderr.read()}")
        time.sleep(0.02)
    raise AssertionError("release fixture server did not publish readiness")


def test_release_fixture_server_exposes_only_its_root_and_cleans_readiness(
    tmp_path: Path,
) -> None:
    root = tmp_path / "dist"
    root.mkdir()
    root.joinpath("manifest.json").write_bytes(b'{"channel":"local"}')
    outside = tmp_path / "outside.txt"
    outside.write_text("secret", encoding="utf-8")
    ready = tmp_path / "ready.json"
    process = subprocess.Popen(
        [
            sys.executable,
            str(SERVER),
            "--root",
            str(root),
            "--ready-file",
            str(ready),
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        state = _wait_for_ready(ready, process)
        assert state["root"] == str(root.resolve())
        assert state["base_url"].startswith("http://127.0.0.1:")
        with urlopen(f"{state['base_url']}/manifest.json", timeout=30) as response:
            assert response.read() == b'{"channel":"local"}'
            last_modified = response.headers["Last-Modified"]
            assert response.headers["Cache-Control"] == "no-store"
        root.joinpath("manifest.json").write_bytes(b'{"channel":"promoted"}')
        conditional = Request(f"{state['base_url']}/manifest.json")
        conditional.add_header("If-Modified-Since", last_modified)
        conditional.add_header("If-None-Match", '"stale"')
        with urlopen(conditional, timeout=30) as response:
            assert response.status == 200
            assert response.read() == b'{"channel":"promoted"}'
        try:
            urlopen(f"{state['base_url']}/../outside.txt", timeout=30)
        except HTTPError as error:
            with error:
                assert error.code == 404
        else:
            raise AssertionError("fixture server escaped its configured root")
    finally:
        process.terminate()
        process.communicate(timeout=5)

    assert not ready.exists()


@contextmanager
def _serving(server):
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        yield server
    finally:
        server.shutdown()
        thread.join(timeout=5)


@pytest.fixture
def tunnel_socket() -> Iterator[Path]:
    # Pytest's worker and node directories can exceed sockaddr_un's limit.
    with tempfile.TemporaryDirectory(prefix="capsem-tunnel-", dir="/tmp") as private:
        yield Path(private) / "staging.sock"


@pytest.mark.parametrize("preview_url", [None, f"https://1234abcd.{tunnel.PREVIEW_PROJECT}/qualification/fixture"])
def test_staging_tunnel_relays_only_the_preview_destination(tunnel_socket, monkeypatch, preview_url):
    upstream, peer = socket.socketpair()
    peer.settimeout(2)
    destinations = []

    def connect(address, *, timeout):
        destinations.append(address)
        return upstream

    monkeypatch.setattr(tunnel.socket, "create_connection", connect)
    path = tunnel_socket
    destination = tunnel.PREVIEW_HOST if preview_url is None else f"1234abcd.{tunnel.PREVIEW_PROJECT}"
    other_preview = f"abcd1234.{tunnel.PREVIEW_PROJECT}"
    with (
        upstream,
        peer,
        tunnel._host_listener(path, preview_url) as host,
        _serving(host),
        tunnel._RelayServer(path, 0) as relay,
        _serving(relay),
    ):
        assert path.stat().st_mode & 0o777 == 0o600
        for request in (
            b"CONNECT example.test:443 HTTP/1.1\r\n\r\n",
            f"CONNECT {other_preview}:443 HTTP/1.1\r\n\r\n".encode(),
            b"x" * tunnel.HEADER_LIMIT,
        ):
            with socket.socket() as client:
                client.settimeout(2)
                client.connect(relay.server_address)
                client.sendall(request)
                with client.makefile("rb") as stream:
                    assert stream.readline() == b"HTTP/1.1 403 Forbidden\r\n"
        assert destinations == []

        with socket.socket() as client:
            client.settimeout(2)
            client.connect(relay.server_address)
            client.sendall(f"CONNECT {destination}:443 HTTP/1.1\r\n\r\nfirst bytes".encode())
            with client.makefile("rb") as stream:
                assert stream.readline() == b"HTTP/1.1 200 Connection established\r\n"
                assert stream.readline() == b"\r\n"
                assert peer.recv(1024) == b"first bytes"
                client.shutdown(socket.SHUT_WR)
                assert peer.recv(1024) == b""
                peer.sendall(b"response after half close")
                peer.shutdown(socket.SHUT_WR)
                assert stream.read() == b"response after half close"
        assert destinations == [(destination, 443)]
    assert not path.exists()


@pytest.mark.parametrize(
    "host",
    [
        "main.release-eq7.pages.dev",
        "1234abcd.release-eq7.pages.dev.example.test",
        "1234abcd.release-eq7.pages.dev:443",
        "user@staging.release-eq7.pages.dev",
    ],
)
def test_preview_cannot_select_an_unapproved_host(host):
    with pytest.raises(ValueError, match="release fixture preview must use"):
        tunnel.preview_base(f"https://{host}/qualification/fixture")


def test_staging_tunnel_refuses_shared_socket_directory(tmp_path):
    tmp_path.chmod(0o755)
    with (
        pytest.raises(ValueError, match="mode-0700"),
        tunnel._host_listener(tmp_path / "staging.sock"),
    ):
        pytest.fail("opened a tunnel in a shared directory")
