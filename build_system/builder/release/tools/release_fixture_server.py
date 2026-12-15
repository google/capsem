#!/usr/bin/env python3
"""Release-owned exact-byte loopback transport for transition fixtures."""

from __future__ import annotations

import contextlib
import http.server
import ipaddress
import os
import re
import socket
import socketserver
import ssl
import threading
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

FIXTURE_TLS_DIR_ENV = "CAPSEM_RELEASE_FIXTURE_TLS_DIR"
HOSTNAME_FILE = "hostname"
CERTIFICATE_FILE = "certificate.pem"
PRIVATE_KEY_FILE = "private-key.pem"


@dataclass(frozen=True)
class ReleaseFixtureTLS:
    directory: Path
    hostname: str

    @classmethod
    def from_directory(cls, directory: Path) -> ReleaseFixtureTLS:
        directory = directory.resolve(strict=True)
        hostname = (directory / HOSTNAME_FILE).read_text(encoding="ascii").strip()
        label = r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
        if len(hostname) > 253 or not re.fullmatch(rf"{label}(?:\.{label})*", hostname, re.ASCII):
            raise ValueError("release fixture hostname must be a lowercase DNS name")
        if all(part.isdecimal() for part in hostname.split(".")):
            raise ValueError("release fixture hostname must be a DNS name")
        for name in (CERTIFICATE_FILE, PRIVATE_KEY_FILE):
            if not (directory / name).is_file():
                raise ValueError(f"release fixture is missing {name}")
        return cls(directory, hostname)

    @classmethod
    def from_environment(cls) -> ReleaseFixtureTLS | None:
        directory = os.environ.get(FIXTURE_TLS_DIR_ENV)
        return cls.from_directory(Path(directory)) if directory else None

    def context(self) -> ssl.SSLContext:
        addresses = socket.getaddrinfo(self.hostname, None, type=socket.SOCK_STREAM)
        if not addresses or any(
            not ipaddress.ip_address(row[4][0]).is_loopback for row in addresses
        ):
            raise ValueError("release fixture hostname must resolve to loopback")
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(
            self.directory / CERTIFICATE_FILE, self.directory / PRIVATE_KEY_FILE, password=""
        )
        return context


class ExactReleaseHandler(http.server.SimpleHTTPRequestHandler):
    """Serve current file bytes and never validate a stale conditional hit."""

    root: Path

    def __init__(
        self,
        request: socket.socket | tuple[bytes, socket.socket],
        client_address: tuple[str, int],
        server: socketserver.BaseServer,
    ) -> None:
        super().__init__(request, client_address, server, directory=str(self.root))

    def translate_path(self, path: str) -> str:
        candidate = Path(super().translate_path(path)).resolve()
        if not candidate.is_relative_to(self.root):
            return str(self.root / ".capsem-forbidden")
        return str(candidate)

    def send_head(self):
        # SimpleHTTPRequestHandler otherwise returns 304 from a one-second
        # Last-Modified timestamp after an atomic same-second promotion.
        for header in ("If-Modified-Since", "If-None-Match"):
            if header in self.headers:
                del self.headers[header]
        return super().send_head()

    def end_headers(self) -> None:
        self.send_header("Cache-Control", "no-store")
        super().end_headers()

    def log_message(self, format: str, *args: object) -> None:
        return


def handler_for_root(root: Path) -> type[ExactReleaseHandler]:
    resolved = root.resolve()
    return type(
        "RootedExactReleaseHandler",
        (ExactReleaseHandler,),
        {"root": resolved},
    )


@contextlib.contextmanager
def serve_release_root(
    root: Path, *, tls: ReleaseFixtureTLS | None = None, port: int = 0
) -> Iterator[str]:
    """Serve one existing root on loopback."""

    resolved = root.resolve()
    if not resolved.is_dir():
        raise ValueError(f"release fixture root must be a directory: {resolved}")
    with serve_release_handler(handler_for_root(resolved), tls=tls, port=port) as base:
        yield base


@contextlib.contextmanager
def serve_release_handler(
    handler: type[http.server.BaseHTTPRequestHandler], *, tls: ReleaseFixtureTLS | None = None, port: int = 0
) -> Iterator[str]:
    """Serve a release test handler on a single loopback origin."""
    context = tls.context() if tls else None
    with http.server.ThreadingHTTPServer(("127.0.0.1", port), handler) as server:
        if context is not None:
            server.socket = context.wrap_socket(server.socket, server_side=True)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            host, port = server.server_address[:2]
            yield f"https://{tls.hostname}:{port}" if tls else f"http://{host}:{port}"
        finally:
            server.shutdown()
            thread.join(timeout=5)
