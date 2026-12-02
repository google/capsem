"""Provide authenticated publisher metadata to the sealed install proof."""

import os
import stat
import tempfile
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
from pathlib import Path

from ..release.tools.release_fixture_server import (
    CERTIFICATE_FILE,
    FIXTURE_TLS_DIR_ENV,
    HOSTNAME_FILE,
    PRIVATE_KEY_FILE,
    ReleaseFixtureTLS,
)
from ..release.tools.staging_fixture_tunnel import (
    PREVIEW_PROXY,
    RELAY_PORT,
    immutable_preview_base,
    preview_base,
    serve_preview_tunnel,
)
from .docker import Docker, Mount
from .errors import GateError
from .productschema import InstallConfig

_FIXTURE_FILES = (HOSTNAME_FILE, CERTIFICATE_FILE, PRIVATE_KEY_FILE)
PREVIEW_URL_ENV = "CAPSEM_RELEASE_PREVIEW_URL"
PREVIEW_SOCKET_ENV = "CAPSEM_RELEASE_PREVIEW_SOCKET"
INSTALL_PREVIEW_URL_ENV = "CAPSEM_INSTALL_PREVIEW_URL"
INSTALL_PREVIEW_SOCKET_ENV = "CAPSEM_INSTALL_PREVIEW_SOCKET"
INSTALL_UPDATE_PREVIEW_ENV = "CAPSEM_INSTALL_UPDATE_PREVIEW_URL"
INSTALL_UPDATE_PREVIEW_PATH = "/qualification/install-update-080"


@dataclass(frozen=True)
class PreviewInstallFixture:
    url: str
    socket: Mount
    relay: Path

    @classmethod
    def from_socket(cls, settings: InstallConfig, checkout: Path, url: str, path: Path) -> "PreviewInstallFixture":
        try:
            url = immutable_preview_base(url).geturl()
            if path.is_symlink():
                raise ValueError("the preview socket must be a direct path")
            path = path.resolve(strict=True)
            owner = path.stat()
            parent = path.parent.stat()
            if (
                not stat.S_ISSOCK(owner.st_mode)
                or owner.st_uid != os.getuid()
                or stat.S_IMODE(owner.st_mode) != 0o600
                or parent.st_uid != os.getuid()
                or stat.S_IMODE(parent.st_mode) != 0o700
                or path.is_relative_to(checkout.resolve())
            ):
                raise ValueError("the staging relay requires a private socket outside the source checkout")
        except (OSError, ValueError) as error:
            raise GateError(f"invalid release fixture preview: {error}") from error
        target = Path(settings.release_fixture_input_mount) / "staging.sock"
        relay = Path(settings.mount) / "build_system/builder/release/tools/staging_fixture_tunnel.py"
        return cls(url, Mount.generated(str(path), str(target)), relay)

    def environment(self) -> dict[str, str]:
        return {
            "CAPSEM_DEB_INSTALLED": "1",
            "HTTPS_PROXY": PREVIEW_PROXY,
            "https_proxy": PREVIEW_PROXY,
            "NO_PROXY": "127.0.0.1,localhost",
            "no_proxy": "127.0.0.1,localhost",
        }

    def install_suite_environment(self) -> dict[str, str]:
        base = preview_base(self.url)._replace(path=INSTALL_UPDATE_PREVIEW_PATH).geturl()
        return {**self.environment(), INSTALL_UPDATE_PREVIEW_ENV: base}

    def options(self) -> tuple[str, ...]:
        return ()

    def arguments(self) -> tuple[str, ...]:
        return ("--replay-preview", "--preview-url", self.url)

    def mounts(self) -> tuple[Mount, ...]:
        return (self.socket,)

    def install(self, docker: Docker, container: str, user: str) -> None:
        docker.exec(
            container,
            ["python3", str(self.relay), "relay", self.socket.target, "--port", str(RELAY_PORT)],
            detach=True,
        )


@dataclass(frozen=True)
class InstallFixture:
    tls: ReleaseFixtureTLS
    input_mount: Path
    guest_dir: Path

    @classmethod
    def require(cls, settings: InstallConfig, checkout: Path) -> "InstallFixture":
        try:
            tls = ReleaseFixtureTLS.from_environment()
        except (OSError, ValueError) as error:
            raise GateError(f"invalid release HTTPS fixture: {error}") from error
        if tls is None:
            raise GateError(
                f"installed release glow-up requires a trusted HTTPS fixture via {FIXTURE_TLS_DIR_ENV}"
            )
        root = checkout.resolve()
        if any((tls.directory / name).resolve().is_relative_to(root) for name in _FIXTURE_FILES):
            raise GateError("release HTTPS fixture files must be outside the source checkout")
        return cls(tls, Path(settings.release_fixture_input_mount), Path(settings.release_fixture_guest_dir))

    def environment(self) -> dict[str, str]:
        return {FIXTURE_TLS_DIR_ENV: str(self.guest_dir)}

    def options(self) -> tuple[str, ...]:
        return ("--add-host", f"{self.tls.hostname}:127.0.0.1")

    def arguments(self) -> tuple[str, ...]:
        return ()

    def mounts(self) -> tuple[Mount, ...]:
        return tuple(
            Mount.generated(str(self.tls.directory / name), str(self.input_mount / name))
            for name in _FIXTURE_FILES
        )

    def install(self, docker: Docker, container: str, user: str) -> None:
        docker.exec(container, ["install", "-d", "-o", user, "-m", "0700", str(self.guest_dir)])
        for name in _FIXTURE_FILES:
            docker.exec(
                container,
                ["install", "-o", user, "-m", "0400", str(self.input_mount / name), str(self.guest_dir / name)],
            )


@contextmanager
def transition_preview(
    settings: InstallConfig,
    checkout: Path,
    *,
    url_variable: str = PREVIEW_URL_ENV,
    socket_variable: str = PREVIEW_SOCKET_ENV,
) -> Iterator[PreviewInstallFixture | None]:
    url = os.environ.get(url_variable)
    supplied = os.environ.get(socket_variable)
    if not url:
        if supplied:
            raise GateError(f"install preview socket requires {url_variable}")
        yield None
        return
    if supplied:
        yield PreviewInstallFixture.from_socket(settings, checkout, url, Path(supplied))
        return
    try:
        origin = immutable_preview_base(url).geturl()
    except ValueError as error:
        raise GateError(f"invalid release fixture preview: {error}") from error
    with tempfile.TemporaryDirectory(prefix="csm-preview-") as root:
        socket = Path(root) / "relay.sock"
        with serve_preview_tunnel(socket, origin):
            yield PreviewInstallFixture.from_socket(settings, checkout, origin, socket)


@contextmanager
def preview_egress() -> Iterator[dict[str, str]]:
    """Keep the selected preview listeners in the parent network namespace."""
    sockets: dict[str, Path] = {}
    environment: dict[str, str] = {}
    with ExitStack() as stack:
        for url_variable, socket_variable in (
            (PREVIEW_URL_ENV, PREVIEW_SOCKET_ENV),
            (INSTALL_PREVIEW_URL_ENV, INSTALL_PREVIEW_SOCKET_ENV),
        ):
            url = os.environ.get(url_variable)
            if not url or os.environ.get(socket_variable):
                continue
            try:
                preview = immutable_preview_base(url)
                if preview.netloc not in sockets:
                    directory = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="csm-preview-")))
                    path = directory / "relay.sock"
                    stack.enter_context(serve_preview_tunnel(path, preview.geturl()))
                    sockets[preview.netloc] = path
            except (OSError, ValueError) as error:
                raise GateError(f"cannot prepare release fixture preview: {error}") from error
            environment[socket_variable] = str(sockets[preview.netloc])
        yield environment
