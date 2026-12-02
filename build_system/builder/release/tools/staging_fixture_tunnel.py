"""Relay the installed updater's TLS connection to the release preview.

Run the Unix listener on the host and the loopback listener inside the sealed
namespace. The updater still performs TLS and verifies the publisher hostname.
"""

from __future__ import annotations

import argparse
import contextlib
import os
import re
import select
import signal
import socket
import socketserver
import stat
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from urllib.parse import ParseResult, urlparse

PREVIEW_PROJECT = "release-eq7.pages.dev"
PREVIEW_HOST = f"staging.{PREVIEW_PROJECT}"
PREVIEW_PORT = 443
RELAY_PORT = 48762
PREVIEW_PROXY = f"http://127.0.0.1:{RELAY_PORT}"
HEADER_LIMIT = 8192
CONNECT_TIMEOUT = 8
IDLE_TIMEOUT = 30


def preview_base(value: str) -> ParseResult:
    parsed = urlparse(value.rstrip("/"))
    deployment_host = re.fullmatch(rf"[0-9a-f]{{8}}\.{re.escape(PREVIEW_PROJECT)}", parsed.netloc)
    if (
        parsed.scheme != "https"
        or (parsed.netloc != PREVIEW_HOST and not deployment_host)
        or parsed.query
        or parsed.fragment
        or parsed.params
        or not re.fullmatch(r"/qualification/[a-z0-9][a-z0-9_-]{0,63}", parsed.path)
    ):
        raise ValueError(f"release fixture preview must use https://<deployment>.{PREVIEW_PROJECT}/qualification/<id>")
    return parsed


def immutable_preview_base(value: str) -> ParseResult:
    parsed = preview_base(value)
    if parsed.netloc == PREVIEW_HOST:
        raise ValueError("installed release proof requires an immutable Pages deployment URL")
    return parsed


def _forward(left: socket.socket, right: socket.socket) -> None:
    peers = {left: right, right: left}
    while peers:
        readable, _, _ = select.select(list(peers), [], [], IDLE_TIMEOUT)
        if not readable:
            return
        for source in readable:
            target = peers[source]
            data = source.recv(65536)
            if data:
                target.sendall(data)
            else:
                del peers[source]
                target.shutdown(socket.SHUT_WR)


def _connect_request(client: socket.socket, connect_line: bytes) -> bytes | None:
    request = bytearray()
    deadline = time.monotonic() + CONNECT_TIMEOUT
    while len(request) < HEADER_LIMIT:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return None
        client.settimeout(remaining)
        chunk = client.recv(min(1024, HEADER_LIMIT - len(request)))
        if not chunk:
            return None
        request.extend(chunk)
        headers, separator, body = request.partition(b"\r\n\r\n")
        if separator:
            first_line = headers.partition(b"\r\n")[0]
            if first_line == connect_line:
                client.settimeout(CONNECT_TIMEOUT)
                return bytes(body)
            break
    client.sendall(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    return None


class _StagingTunnel(socketserver.BaseRequestHandler):
    server: _TunnelServer

    def handle(self) -> None:
        client = self.request
        client.settimeout(CONNECT_TIMEOUT)
        try:
            initial_data = _connect_request(client, self.server.connect_line)
            if initial_data is None:
                return
            try:
                upstream = socket.create_connection(
                    (self.server.preview_host, PREVIEW_PORT), timeout=CONNECT_TIMEOUT
                )
            except OSError:
                client.sendall(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                return
            with upstream:
                client.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
                if initial_data:
                    upstream.sendall(initial_data)
                _forward(client, upstream)
        except OSError:
            return


class _Relay(socketserver.BaseRequestHandler):
    server: _RelayServer

    def handle(self) -> None:
        self.request.settimeout(CONNECT_TIMEOUT)
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as upstream:
                upstream.settimeout(CONNECT_TIMEOUT)
                upstream.connect(str(self.server.tunnel_path))
                _forward(self.request, upstream)
        except OSError:
            return


class _RelayServer(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self, path: Path, port: int) -> None:
        self.tunnel_path = path
        super().__init__(("127.0.0.1", port), _Relay)


class _TunnelServer(socketserver.ThreadingUnixStreamServer):
    daemon_threads = True

    def __init__(self, path: Path, preview_host: str) -> None:
        self.preview_host = preview_host
        self.connect_line = f"CONNECT {preview_host}:{PREVIEW_PORT} HTTP/1.1".encode("ascii")
        super().__init__(str(path), _StagingTunnel)


@contextlib.contextmanager
def _host_listener(path: Path, preview_url: str | None = None) -> Iterator[_TunnelServer]:
    selected_host = preview_base(preview_url).netloc if preview_url is not None else PREVIEW_HOST
    parent = path.parent.stat()
    if parent.st_uid != os.getuid() or stat.S_IMODE(parent.st_mode) != 0o700:
        raise ValueError("the staging tunnel requires a caller-owned mode-0700 directory")
    with _TunnelServer(path, selected_host) as server:
        try:
            path.chmod(0o600)
            yield server
        finally:
            path.unlink()


@contextlib.contextmanager
def serve_preview_tunnel(path: Path, preview_url: str) -> Iterator[None]:
    """Hold one host relay for the lifetime of a disposable native replay."""
    with _host_listener(path, preview_url) as server:
        worker = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.1}, daemon=True)
        worker.start()
        try:
            yield
        finally:
            server.shutdown()
            worker.join()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="mode", required=True)
    host = commands.add_parser("host", help="listen on a new socket in a private host directory")
    host.add_argument("socket", type=Path)
    host.add_argument("--preview-url", help="pin one approved preview deployment for this relay")
    relay = commands.add_parser("relay", help="listen on loopback inside the namespace")
    relay.add_argument("socket", type=Path)
    relay.add_argument("--port", type=int, required=True)
    args = parser.parse_args()
    listener = (
        _host_listener(args.socket, args.preview_url)
        if args.mode == "host" else _RelayServer(args.socket, args.port)
    )

    def stop(signum: int, frame: object) -> None:
        raise SystemExit(0)

    signal.signal(signal.SIGTERM, stop)
    with listener as server, contextlib.suppress(KeyboardInterrupt):
        server.serve_forever()


if __name__ == "__main__":
    main()
