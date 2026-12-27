"""The rehearsal server must refuse and delay what a public registry does."""

import base64
import json
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

import pytest
from capsem_builder import crypto
from capsem_builder.release.tools import client_publishers
from capsem_builder.release.tools.client_package_archives import Package
from capsem_builder.release.tools.client_registry import (
    PUBLIC,
    Registries,
    inspect,
    published_files,
    rehearsal_registries,
)
from capsem_builder.release.tools.rehearsal_registry import rehearsal_registry


def _npm(tmp_path: Path) -> Package:
    archive = tmp_path / "capsem-sdk-0.8.0.tgz"
    archive.write_bytes(b"sdk archive")
    return Package("npm", "@capsem/sdk", "0.8.0", "sdk/typescript", (archive,))


def _put(registries: Registries, package: Package, token: str = "rehearsal") -> int:
    data = base64.b64encode(package.archives[0].read_bytes()).decode()
    body = {"name": package.name, "dist-tags": {"latest": package.version},
            "versions": {package.version: {"name": package.name, "version": package.version, "dist": {}}},
            "_attachments": {"sdk.tgz": {"data": data}}}
    request = Request(f"{registries.npm}/@capsem%2fsdk", data=json.dumps(body).encode(), method="PUT",
                      headers={"Authorization": f"Bearer {token}"})
    with urlopen(request, timeout=10) as response:
        return response.status


def _upload(registries: Registries, archive: Path, digest: str) -> int:
    boundary = "rehearsal-boundary"
    fields = {"name": "capsem", "version": "0.8.0", "sha256_digest": digest}
    body = b"".join(f'--{boundary}\r\nContent-Disposition: form-data; name="{key}"\r\n\r\n{value}\r\n'.encode()
                    for key, value in fields.items())
    body += (f'--{boundary}\r\nContent-Disposition: form-data; name="content"; filename="{archive.name}"\r\n'
             "Content-Type: application/octet-stream\r\n\r\n").encode() + archive.read_bytes()
    body += f"\r\n--{boundary}--\r\n".encode()
    credentials = base64.b64encode(b"__token__:rehearsal").decode()
    request = Request(registries.pypi_upload, data=body, method="POST", headers={
        "Authorization": f"Basic {credentials}", "Content-Type": f"multipart/form-data; boundary={boundary}"})
    with urlopen(request, timeout=10) as response:
        return response.status


def test_a_new_npm_version_is_unknown_then_listed_before_its_archive(tmp_path: Path) -> None:
    package = _npm(tmp_path)
    with rehearsal_registry() as registries:
        assert inspect(package, registries) == {}
        assert _put(registries, package) == 201
        assert inspect(package, registries) == {}
        with pytest.raises(HTTPError, match="404"):
            inspect(package, registries)
        assert list(inspect(package, registries)) == [package.archives[0]]


def test_the_publisher_waits_through_that_delay(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    package = _npm(tmp_path)
    monkeypatch.setattr(client_publishers.time, "sleep", lambda _seconds: None)
    with rehearsal_registry() as registries:
        _put(registries, package)
        client_publishers._await_public(package, registries)


def test_a_published_version_is_immutable_and_needs_the_rehearsal_identity(tmp_path: Path) -> None:
    package = _npm(tmp_path)
    with rehearsal_registry() as registries:
        with pytest.raises(HTTPError, match="403"):
            _put(registries, package, token="someone-else")
        _put(registries, package)
        with pytest.raises(HTTPError, match="403"):
            _put(registries, package)


def test_python_files_round_trip_once_with_their_declared_digest(tmp_path: Path) -> None:
    archive = tmp_path / "capsem-0.8.0-py3-none-any.whl"
    archive.write_bytes(b"wheel\r\nbytes\n")
    package = Package("pypi", "capsem", "0.8.0", "sdk/python", (archive,))
    digest = crypto.sha256(archive.read_bytes()).hexdigest()
    with rehearsal_registry() as registries:
        with pytest.raises(HTTPError, match="400"):
            _upload(registries, archive, "0" * 64)
        assert inspect(package, registries) == {}
        assert _upload(registries, archive, digest) == 200
        assert list(inspect(package, registries)) == [archive]
        with urlopen(f"{registries.pypi}/simple/capsem/", timeout=10) as response:
            assert f"{archive.name}#sha256={digest}" in response.read().decode()
        with pytest.raises(HTTPError, match="400"):
            _upload(registries, archive, digest)


@pytest.mark.parametrize("origin", [
    "https://registry.npmjs.org", "http://registry.example:80", "http://127.0.0.1", "http://127.0.0.1:80/path",
    "http://user@localhost:80",
])
def test_only_a_loopback_server_can_stand_in_for_the_registries(origin: str) -> None:
    with pytest.raises(ValueError, match="loopback"):
        rehearsal_registries(origin)


def test_neither_destination_accepts_the_others_downloads(tmp_path: Path) -> None:
    package = _npm(tmp_path)
    rehearsal = rehearsal_registries("http://127.0.0.1:4873")
    assert rehearsal.rehearsal and not PUBLIC.rehearsal
    for registries, origin in ((PUBLIC, rehearsal.npm), (rehearsal, PUBLIC.npm)):
        payload = {"name": package.name, "version": package.version, "dist": {"tarball": f"{origin}/sdk.tgz"}}
        with pytest.raises(ValueError, match="origin"):
            published_files(package, payload, registries)


def test_a_rehearsed_npm_upload_needs_no_identity_and_leaves_no_public_record(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from capsem_builder.gate.config import load

    package = _npm(tmp_path)
    commands: list[list[str]] = []

    def run(_config: object, argv: list[str], child: dict[str, str]) -> None:
        commands.append(argv)
        assert Path(child["NPM_CONFIG_USERCONFIG"]).read_text() == "//127.0.0.1:4873/:_authToken=rehearsal\n"

    monkeypatch.setattr(client_publishers, "_run", run)
    client_publishers._upload(load(Path(__file__).resolve().parents[3]), package, list(package.archives), {},
                              rehearsal_registries("http://127.0.0.1:4873"))
    assert "--registry=http://127.0.0.1:4873" in commands[0]
    assert "--provenance" not in commands[0]
