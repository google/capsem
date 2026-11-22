"""The privileged systemd container the install proof runs inside.

Two host facts decide what this container can prove, and both were buried in
the middle of a 270-line recipe. On Linux with `/dev/kvm` and
`/dev/vhost-vsock` it boots a real guest and the glow-up is complete; without
them the run is a Linux packaging proof only, and saying which one happened is
the difference between a passing gate and a meaningful one.

Device names, timeouts, and the container's identity are `[install]` in
`config/gate.toml`.

Rosetta is checked twice on purpose. A privileged systemd container has
removed Colima's binfmt registration before now, and that breaks every later
x86 build on the machine rather than only this run -- so the second check
attributes the damage to the thing that caused it.
"""

from __future__ import annotations

import shutil
import time
from dataclasses import dataclass
from pathlib import Path

from ..policy.dockerpolicy import ContainerNetwork
from ..release.tools.release_fixture_server import (
    CERTIFICATE_FILE,
    FIXTURE_TLS_DIR_ENV,
    HOSTNAME_FILE,
    PRIVATE_KEY_FILE,
    ReleaseFixtureTLS,
)
from . import config as gate_config
from . import host, installimage
from .content import InstallContent, SelectedInstallContent
from .docker import Docker, Mount
from .errors import GateError
from .proc import Runner
from .productschema import InstallConfig

_FIXTURE_FILES = (HOSTNAME_FILE, CERTIFICATE_FILE, PRIVATE_KEY_FILE)


@dataclass(frozen=True)
class VmDeviceRuntime:
    """One indivisible device pass-through and runtime-user device selection."""

    docker_options: tuple[str, ...]
    runtime_user_devices: tuple[str, ...]


def virtualisation_runtime(settings: InstallConfig, *, purpose: str) -> VmDeviceRuntime:
    """Pass VM devices and name the required subset for runtime-user setup."""
    options: list[str] = []
    selected: list[str] = []
    for device in settings.vm_devices:
        if not host.device_available(device):
            raise GateError(f"{purpose}; {device} is not readable and writable")
        selected.append(device)
    for device in settings.optional_vm_devices:
        if host.device_available(device):
            selected.append(device)
    for device in selected:
        options += ["--device", device]
    return VmDeviceRuntime(tuple(options), settings.vm_devices)


def systemd_command(settings: InstallConfig, devices: tuple[str, ...]) -> list[str]:
    """Start systemd before postinstall grants current-session device access."""
    return [
        "bash",
        settings.vm_device_setup_script,
        settings.guest_user.name,
        settings.systemd_command,
        *devices,
    ]


def verify_vm_device_access(docker: Docker, container: str, settings: InstallConfig) -> None:
    """Prove package postinstall repaired the stale manager's device access."""
    user = settings.guest_user.name
    for device in settings.vm_devices:
        docker.exec(container, ["test", "-r", device, "-a", "-w", device], user=user)


def claim_owned_paths(docker: Docker, container: str, settings: InstallConfig) -> None:
    """Grant the proof user its scratch trees and replaceable parent entries."""
    guest = settings.guest_user.name
    owned = settings.layout.owned_paths(settings.mount)
    docker.exec(container, ["mkdir", "-p", *owned])
    docker.exec(container, ["chown", "-R", f"{guest}:{guest}", *owned])
    # Replacing a scratch directory needs its parent's entry permission;
    # recursively changing the parent would also claim unrelated output.
    parents = settings.layout.owned_parent_paths(settings.mount)
    docker.exec(container, ["chown", f"{guest}:{guest}", *parents])


class InstallContainer:
    """A systemd container, its host prerequisites, and its file ownership."""

    def __init__(
        self,
        runner: Runner,
        *,
        content: InstallContent | None = None,
        inputs: tuple[Path, ...] = (),
        sleep=time.sleep,
    ) -> None:
        self._runner = runner
        self._docker = Docker(runner)
        self._config = gate_config.for_root(runner.root)
        self._settings = self._config.install
        self._content = content
        #: Read-only roots mounted at their own host path, so the absolute
        #: `file://` URLs a fetched or rehearsed cohort carries resolve inside.
        self._inputs = tuple(path.resolve() for path in inputs)
        self.name = self._settings.container
        self._owned = self._settings.layout.owned_paths(self._settings.mount)
        self._sleep = sleep
        self._rosetta_required = False
        self._runtime_user_devices: tuple[str, ...] = ()
        self.boots_a_guest = False
        self._release_fixture: ReleaseFixtureTLS | None = None

    def require_release_fixture(self) -> None:
        """Collect only the dedicated HTTPS fixture inputs for installed tests."""
        try:
            fixture = ReleaseFixtureTLS.from_environment()
        except (OSError, ValueError) as error:
            raise GateError(f"invalid release HTTPS fixture: {error}") from error
        if fixture is None:
            raise GateError(
                f"installed release glow-up requires a trusted HTTPS fixture via {FIXTURE_TLS_DIR_ENV}"
            )
        root = self._config.root.resolve()
        if any((fixture.directory / name).resolve().is_relative_to(root) for name in _FIXTURE_FILES):
            raise GateError("release HTTPS fixture files must be outside the source checkout")
        self._release_fixture = fixture

    def release_fixture_environment(self) -> dict[str, str]:
        return {FIXTURE_TLS_DIR_ENV: self._settings.release_fixture_guest_dir} if self._release_fixture else {}

    # -- host capability ---------------------------------------------------

    def runtime_options(self) -> list[str]:
        """Device flags for this host, and whether a guest VM can boot here."""
        options = ["--security-opt", "seccomp=unconfined"]
        if not host.on_linux():
            return options

        runtime = virtualisation_runtime(
            self._settings,
            purpose="installed doctor requires KVM and vhost-vsock on the Linux runner",
        )
        options += runtime.docker_options
        self._runtime_user_devices = runtime.runtime_user_devices
        self.boots_a_guest = True
        return options

    def _rosetta_registered(self) -> bool:
        return self._runner.succeeds(
            ["colima", "ssh", "--", "test", "-f", self._settings.rosetta_binfmt]
        )

    def require_rosetta(self) -> None:
        if not host.on_macos() or shutil.which("colima") is None:
            return
        if not self._runner.succeeds(["colima", "status"]):
            return
        if not self._rosetta_registered():
            raise GateError(
                "Colima Rosetta binfmt registration is missing before test-install.\n"
                "Run the canonical bootstrap to repair it before testing packages."
            )
        self._rosetta_required = True

    def verify_rosetta_survived(self) -> None:
        if self._rosetta_required and not self._rosetta_registered():
            raise GateError(
                "systemd install container removed Colima's Rosetta binfmt registration"
            )

    # -- lifecycle ---------------------------------------------------------

    def start(self, *, options: list[str]) -> None:
        self._runner.note("Starting systemd container...")
        image = installimage.require_local_image(self._runner, self._config)
        fixture = self._release_fixture
        fixture_input = Path(self._settings.release_fixture_input_mount)
        fixture_guest = Path(self._settings.release_fixture_guest_dir)
        if fixture:
            options = [*options, "--add-host", f"{fixture.hostname}:127.0.0.1"]
        # A stable name plus a preemptive removal is what recovers from a
        # predecessor that died before its own cleanup -- a cargo SIGTERM under
        # a Colima OOM, for instance.
        self._docker.remove(self.name)
        start_systemd_container(
            self._docker,
            self._settings,
            network=self._settings.runtime_network,
            name=self.name,
            image=image,
            command=systemd_command(self._settings, self._runtime_user_devices),
            options=options,
            mounts=[
                Mount.generated(
                    str(self._config.path(self._settings.layout.glowup_evidence)),
                    f"{self._settings.mount}/{self._settings.layout.glowup_evidence}",
                    "rw",
                ),
                # What the image could not carry: the package this proof
                # installs is written by an earlier step, long after the image
                # was built. Read-only, so the proof cannot alter the artifact
                # it exists to verify.
                *(
                    Mount.generated(str(self._config.root / name), f"{self._settings.mount}/{name}")
                    for name in self._settings.generated_inputs
                    if (self._config.root / name).exists()
                ),
                *self._content_mounts(),
                *(Mount.generated(str(path), str(path)) for path in self._inputs),
                *(
                    Mount.generated(str(fixture.directory / name), str(fixture_input / name))
                    for name in _FIXTURE_FILES
                    if fixture
                ),
            ],
            sleep=self._sleep,
        )
        claim_owned_paths(self._docker, self.name, self._settings)
        if fixture:
            user = self._settings.guest_user.name
            self._docker.exec(
                self.name, ["install", "-d", "-o", user, "-m", "0700", str(fixture_guest)]
            )
            for name in _FIXTURE_FILES:
                self._docker.exec(
                    self.name,
                    ["install", "-o", user, "-m", "0400", str(fixture_input / name), str(fixture_guest / name)],
                )

    def verify_vm_device_access(self) -> None:
        if self.boots_a_guest:
            verify_vm_device_access(self._docker, self.name, self._settings)

    def _content_mounts(self) -> tuple[Mount, ...]:
        if self._content is None:
            return ()
        mounts = [
            Mount.generated(
                str(self._content.content.assets),
                f"{self._settings.mount}/{self._config.functional.assets_dir}",
            ),
        ]
        if isinstance(self._content, SelectedInstallContent):
            # stage-release-test-inputs writes absolute file:// URLs. Mounting
            # the one content root at the same address keeps those immutable
            # bytes resolvable without exposing the checkout or public egress.
            root = self._content.content.root.resolve()
            mounts.append(Mount.generated(str(root), str(root)))
        return tuple(mounts)

    def return_paths(self) -> None:
        """Hand the container's writes back to the host user that owns them."""
        uid, gid = host.user()
        self._docker.exec(self.name, ["chown", "-R", f"{uid}:{gid}", *self._owned], check=False)

    def hand_back(self, path: str) -> None:
        """Return one host-owned path mid-run, before a host tool reads it."""
        uid, gid = host.user()
        self._docker.shell(self.name, f"mkdir -p {path} && chown -R {uid}:{gid} {path}")

    def stop(self) -> None:
        self._docker.remove(self.name, strict=True)

    def capture_storage_failure(self) -> None:
        """Keep filesystem attribution in the run log before scratch teardown."""
        for command in self._settings.failure_storage_commands:
            try:
                self._docker.exec(self.name, list(command), check=False)
            except (GateError, OSError) as error:
                self._runner.note(f"Install storage diagnostics unavailable: {error}")


def start_systemd_container(
    docker: Docker,
    settings: InstallConfig,
    *,
    name: str,
    image: str,
    command: list[str],
    network: ContainerNetwork,
    options: list[str] | None = None,
    mounts: list[Mount] | None = None,
    attempts: int | None = None,
    sleep=time.sleep,
) -> None:
    """One native-supervisor boot primitive for sealed and public install proofs."""
    tmpfs = [flag for path in settings.tmpfs_paths for flag in ("--tmpfs", path)]
    docker.run_detached(
        name=name,
        image=image,
        command=command,
        network=network,
        options=["--privileged", "--cgroupns=host", *(options or []), *tmpfs],
        mounts=[Mount(settings.cgroup_path, settings.cgroup_path, "rw"), *(mounts or [])],
    )
    await_systemd(
        docker,
        name,
        attempts=settings.systemd_ready_attempts if attempts is None else attempts,
        interval=settings.systemd_ready_interval_seconds,
        sleep=sleep,
    )


def await_systemd(
    docker: Docker,
    container: str,
    *,
    attempts: int,
    interval: float,
    sleep=time.sleep,
) -> None:
    """Wait for systemd to finish coming up inside a container.

    `degraded` counts: a container with one failed unit still installs
    packages, and refusing it would fail the gate on something it does not
    test.
    """
    for _ in range(attempts):
        state = docker.shell_capture(
            container, "systemctl is-system-running --wait 2>/dev/null || true"
        )
        if "running" in state or "degraded" in state:
            return
        sleep(interval)
    raise GateError(
        f"systemd never reached running or degraded in {container} after {attempts * interval:.0f}s"
    )
