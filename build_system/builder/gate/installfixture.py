"""Provide authenticated publisher metadata to the sealed install proof."""

import os
import stat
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
from .fileactions import remove, scratch_dir
from .productschema import InstallConfig
from .releaseschema import InstallPreviewConfig

_FIXTURE_FILES = (HOSTNAME_FILE, CERTIFICATE_FILE, PRIVATE_KEY_FILE)


@dataclass(frozen=True)
class PreviewInstallFixture:
    url: str
    socket: Mount
    relay: Path
    settings: InstallPreviewConfig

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
        preview = settings.preview
        target = Path(settings.release_fixture_input_mount) / preview.guest_socket
        relay = Path(settings.mount) / preview.relay_script
        return cls(url, Mount.generated(str(path), str(target)), relay, preview)

    def environment(self) -> dict[str, str]:
        return {
            **dict.fromkeys(self.settings.proxy_variables, PREVIEW_PROXY),
            **dict.fromkeys(self.settings.no_proxy_variables, self.settings.no_proxy),
        }

    def install_suite_environment(self) -> dict[str, str]:
        base = preview_base(self.url)._replace(path=self.settings.update_path).geturl()
        return {**self.environment(), self.settings.update_url: base}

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


def fixture_environment(
    fixture: InstallFixture | PreviewInstallFixture | None, installed_variable: str
) -> dict[str, str]:
    if isinstance(fixture, PreviewInstallFixture):
        return {installed_variable: "1", **fixture.environment()}
    return fixture.environment() if fixture else {}


@contextmanager
def _preview_relay(settings: InstallPreviewConfig, origin: str) -> Iterator[Path]:
    root = scratch_dir(settings.temporary_prefix, Path(settings.temporary_root))
    try:
        socket = root / settings.host_socket
        with serve_preview_tunnel(socket, origin):
            yield socket
    finally:
        remove(root)


@contextmanager
def transition_preview(
    settings: InstallConfig,
    checkout: Path,
    *,
    install_suite: bool = False,
) -> Iterator[PreviewInstallFixture | None]:
    preview = settings.preview
    url_variable, socket_variable = (
        (preview.install_url, preview.install_socket) if install_suite
        else (preview.release_url, preview.release_socket)
    )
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
    with _preview_relay(preview, origin) as socket:
        yield PreviewInstallFixture.from_socket(settings, checkout, origin, socket)


@contextmanager
def preview_egress(settings: InstallConfig) -> Iterator[dict[str, str]]:
    """Keep the selected preview listeners in the parent network namespace."""
    sockets: dict[str, Path] = {}
    environment: dict[str, str] = {}
    preview = settings.preview
    with ExitStack() as stack:
        for url_variable, socket_variable in (
            (preview.release_url, preview.release_socket),
            (preview.install_url, preview.install_socket),
        ):
            url = os.environ.get(url_variable)
            if not url or os.environ.get(socket_variable):
                continue
            try:
                origin = immutable_preview_base(url)
                if origin.netloc not in sockets:
                    sockets[origin.netloc] = stack.enter_context(_preview_relay(preview, origin.geturl()))
            except (OSError, ValueError) as error:
                raise GateError(f"cannot prepare release fixture preview: {error}") from error
            environment[socket_variable] = str(sockets[origin.netloc])
        yield environment
