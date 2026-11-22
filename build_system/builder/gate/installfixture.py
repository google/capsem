"""Mount the dedicated HTTPS fixture and hand private copies to the proof user."""

from dataclasses import dataclass
from pathlib import Path

from ..release.tools.release_fixture_server import (
    CERTIFICATE_FILE,
    FIXTURE_TLS_DIR_ENV,
    HOSTNAME_FILE,
    PRIVATE_KEY_FILE,
    ReleaseFixtureTLS,
)
from .docker import Docker, Mount
from .errors import GateError
from .productschema import InstallConfig

_FIXTURE_FILES = (HOSTNAME_FILE, CERTIFICATE_FILE, PRIVATE_KEY_FILE)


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
