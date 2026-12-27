"""One loopback npm and PyPI server for rehearsing client publication.

A public registry never lets a version be uploaded twice, so the only public
run of the publisher is the release itself, after the native packages are out.
This server speaks the parts of both protocols the real `npm`, `uv`, publisher
and final client test use. It also behaves as slowly as npm did in 0.8.0: a new
version is unknown at first, then listed before its archive downloads.
"""

from __future__ import annotations

import base64
import binascii
import json
import threading
from collections.abc import Iterator
from contextlib import contextmanager
from email import message_from_bytes, policy
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any
from urllib.parse import unquote, urlsplit

from packaging.utils import canonicalize_name

from ... import crypto
from .client_registry import Registries, rehearsal_registries

MAX_UPLOAD_BYTES = 64 << 20


class _Server(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self) -> None:
        super().__init__(("127.0.0.1", 0), _Handler)
        self.lock = threading.Lock()
        self.origin = f"http://127.0.0.1:{self.server_address[1]}"
        self.npm: dict[str, dict[str, Any]] = {}
        self.pypi: dict[tuple[str, str], dict[str, str]] = {}
        self.files: dict[str, bytes] = {}
        # Answers still withheld for a path, as a registry processing an upload.
        self.pending: dict[str, int] = {}

    def withheld(self, path: str) -> bool:
        with self.lock:
            left = self.pending.get(path, 0)
            self.pending[path] = max(left - 1, 0)
            return left > 0


class _Handler(BaseHTTPRequestHandler):
    server: _Server

    def log_message(self, format: str, *args: object) -> None:
        """The publisher and the clients report what matters."""

    def _reply(self, status: int, body: bytes = b"", kind: str = "application/json") -> None:
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def _json(self, value: object, status: int = 200) -> None:
        self._reply(status, json.dumps(value).encode())

    def _body(self) -> bytes | None:
        length = int(self.headers.get("Content-Length") or 0)
        if not 0 < length <= MAX_UPLOAD_BYTES:
            self._json({"error": "upload size"}, 413)
            return None
        return self.rfile.read(length)

    def do_GET(self) -> None:
        path = unquote(urlsplit(self.path).path)
        state = self.server
        if path in state.files:
            if state.withheld(path):
                self._reply(404)
            else:
                self._reply(200, state.files[path], "application/octet-stream")
            return
        parts = path.strip("/").split("/")
        if parts[0] == "simple" and len(parts) == 2:
            rows = {name: url for (project, _), files in state.pypi.items() if project == parts[1]
                    for name, url in files.items()}
            links = "".join(f'<a href="{url}#sha256={crypto.sha256(state.files[urlsplit(url).path]).hexdigest()}">{name}</a>\n'
                            for name, url in rows.items())
            self._reply(200 if rows else 404, f"<!DOCTYPE html><html><body>{links}</body></html>".encode(), "text/html")
        elif parts[0] == "pypi" and len(parts) == 4 and parts[3] == "json":
            files = state.pypi.get((canonicalize_name(parts[1]), parts[2]))
            if files is None:
                self._reply(404)
                return
            self._json({"info": {"name": parts[1], "version": parts[2]}, "urls": [
                {"filename": name, "url": url,
                 "digests": {"sha256": crypto.sha256(state.files[urlsplit(url).path]).hexdigest()}}
                for name, url in files.items()]})
        elif parts[0].startswith("@") and len(parts) in {2, 3}:
            document = state.npm.get("/".join(parts[:2]))
            version = document["versions"].get(parts[2]) if document and len(parts) == 3 else document
            if version is None or state.withheld(path):
                self._json({"error": "not found"}, 404)
            else:
                self._json(version)
        else:
            self._reply(404)

    do_HEAD = do_GET

    def do_PUT(self) -> None:
        name = unquote(urlsplit(self.path).path).strip("/")
        if (body := self._body()) is None:
            return
        document = json.loads(body)
        ((version, metadata),) = document["versions"].items()
        ((_, attachment),) = document.pop("_attachments").items()
        archive = base64.b64decode(attachment["data"], validate=True)
        if self.headers.get("Authorization") != "Bearer rehearsal" or document["name"] != name:
            self._json({"error": "unexpected publisher or package"}, 403)
            return
        state = self.server
        location = f"/{name}/-/{name.rsplit('/', 1)[1]}-{version}.tgz"
        # npm trusts the integrity its publisher declares; so must a client.
        metadata["dist"]["tarball"] = state.origin + location
        with state.lock:
            if version in state.npm.get(name, {}).get("versions", {}):
                self._json({"error": "version already published"}, 403)
                return
            state.files[location] = archive
            known = state.npm.setdefault(name, {"name": name, "versions": {}, "dist-tags": {}})
            known["versions"][version] = metadata
            known["dist-tags"].update(document["dist-tags"])
            state.pending.update({f"/{name}/{version}": 1, location: 1})
        self._json({"ok": True}, 201)

    def do_POST(self) -> None:
        if (body := self._body()) is None:
            return
        try:
            scheme, credentials = self.headers.get("Authorization", " ").split(" ", 1)
            authorized = scheme == "Basic" and base64.b64decode(credentials, validate=True) == b"__token__:rehearsal"
        except binascii.Error:
            authorized = False
        if urlsplit(self.path).path != "/legacy/" or not authorized:
            self._json({"error": "unexpected publisher or path"}, 403)
            return
        form = message_from_bytes(
            f"Content-Type: {self.headers['Content-Type']}\r\n\r\n".encode() + body, policy=policy.HTTP)
        fields: dict[str, bytes] = {}
        filename = ""
        for part in form.iter_parts():
            name = str(part.get_param("name", header="content-disposition"))
            content = part.get_payload(decode=True)
            assert isinstance(content, bytes)
            fields[name] = content
            if name == "content":
                filename = part.get_filename() or ""
        archive, project = fields["content"], canonicalize_name(fields["name"].decode())
        if fields["sha256_digest"].decode() != crypto.sha256(archive).hexdigest() or "/" in filename or not filename:
            self._json({"error": "upload differs from its declared digest"}, 400)
            return
        state = self.server
        with state.lock:
            files = state.pypi.setdefault((project, fields["version"].decode()), {})
            if filename in files:
                self._json({"error": "file already exists"}, 400)
                return
            location = f"/packages/{project}/{filename}"
            state.files[location] = archive
            files[filename] = state.origin + location
        self._reply(200)


@contextmanager
def rehearsal_registry() -> Iterator[Registries]:
    server = _Server()
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield rehearsal_registries(server.origin)
    finally:
        server.shutdown()
        server.server_close()
        thread.join()
