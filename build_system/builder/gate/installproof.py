"""What the install gate actually proves, once the container is up.

Staging comes in two shapes, and they are not interchangeable. A release lane
supplies runtime inputs its manifest already resolved and verified; a local
gate has only this checkout's freshly built assets and must publish a channel
from them before anything can install against it. Only the second produces an
authoritative release graph, which is why only the second hands one over --
see `releasegraph` for why handing over the other kind is worse than handing
over nothing.
"""

from __future__ import annotations

import os
import shlex
import time
from collections.abc import Mapping
from pathlib import Path

from ..release.tools import release_installed_probe
from . import cachelayout, referenceimage
from . import config as gate_config
from .content import RuntimeContent
from .docker import Docker
from .errors import GateError
from .installpairing import NativePairing
from .proc import Runner
from .sourcecommit import SourceCommit


class InstallProof:
    """Stages inputs, installs the package, and runs the proofs against it."""

    def __init__(
        self,
        runner: Runner,
        config: gate_config.GateConfig,
        *,
        source_commit: SourceCommit,
        container: str | None = None,
        sleep=time.sleep,
        pairing: NativePairing | None = None,
    ) -> None:
        self._runner = runner
        self._docker = Docker(runner)
        self._settings = config.install
        self._config = config
        self._guest = self._settings.guest_user
        self._suite = self._settings.suite
        self._container = container or self._settings.container
        self._layout = self._settings.layout
        self._mount = self._settings.mount
        self._environment = config.environment.install_proof
        self._source_commit = source_commit
        self._sleep = sleep
        self._pairing = pairing

    # -- staging -----------------------------------------------------------

    def verify_selected_inputs(self, input_dir: Path) -> None:
        """Rehash the immutable transport through the container's mount view."""
        self._docker.shell(
            self._container,
            f"{self._settings.venv_python} {self._config.modules.verify_inputs_script} "
            f'--input-dir "{input_dir.resolve()}"',
            user=self._guest.name,
            cwd=self._mount,
        )

    def stage_content(self, content: RuntimeContent) -> None:
        """Copy the one mounted, prevalidated asset tree into writable staging."""
        self.stage_content_from(assets=self._config.functional.assets_dir)

    def stage_content_from(self, *, assets: str) -> None:
        """Copy a read-only asset projection into the proof's writable layout."""
        self._docker.shell(
            self._container,
            f'test -f "{assets}/{self._settings.manifest_name}" '
            f'&& rm -rf "{self._layout.assets}" && mkdir -p "{self._layout.assets}" '
            f'&& cp -R "{assets}/." "{self._layout.assets}/"',
            user=self._guest.name,
            cwd=self._mount,
        )

    def start_local_server(self) -> None:
        """Serve the exact local graph over container loopback.

        Selected runtime bytes still need this server: the package under test
        is recorded into a fresh checked graph before installation, so its
        postinst never falls back to the packaged public URL while networking
        is denied.
        """
        self._docker.shell(
            self._container,
            f'rm -rf "{self._layout.channel}" && mkdir -p "{self._layout.channel}" '
            f"&& rm -f {self._settings.serve_ready_file}",
            user=self._guest.name,
            cwd=self._mount,
        )
        self._docker.shell(
            self._container,
            f'python3 {self._suite.serve_script} --root "{self._layout.channel}" '
            f"--ready-file {self._settings.serve_ready_file}",
            user=self._guest.name,
            cwd=self._mount,
            detach=True,
        )
        for _ in range(self._settings.serve_ready_attempts):
            ready = self._docker.exists(
                self._settings.serve_ready_file, self._container, user=self._guest.name
            )
            if ready:
                return
            self._sleep(self._settings.serve_ready_interval_seconds)
        raise GateError("the local release server never reported itself ready")

    # -- installation ------------------------------------------------------

    def packaged_version(self, package: str) -> str:
        return self._docker.capture(self._container, ["dpkg-deb", "-f", package, "Version"])

    def verify_package_dependencies(self, package: str) -> None:
        """Refuse a package whose Depends field is not the helper's exact authority."""
        self._docker.exec(
            self._container,
            [
                self._settings.venv_python,
                f"{self._mount}/{self._suite.runtime_dependencies_script}",
                package,
                "--config",
                f"{self._mount}/{self._suite.runtime_dependencies_config}",
                "--verify-only",
            ],
        )

    def install(self, package: str, *, expected: str, manifest: str | None = None) -> None:
        self._runner.note(f"Installing exact release package via dpkg: {package}")
        self.verify_package_dependencies(package)
        self._docker.shell(
            self._container,
            f'dpkg -i "{package}"',
            env={self._config.environment.install.sudo_user: self._settings.guest_user.name},
        )
        installed = self._docker.capture(
            self._container,
            ["dpkg-query", "-W", "-f=${Version}", self._suite.package_name],
        )
        if installed != expected:
            raise GateError(f"dpkg reports capsem {installed} installed, expected {expected}")
        if manifest is not None:
            self.verify_manifest_source(manifest)

    def verify_manifest_source(self, manifest: str) -> None:
        """Prove the installed product was hydrated from the channel handed over.

        The sealed image preinstalls every declared package dependency, so
        `dpkg -i` runs exactly once. Read the source back anyway: an absent or
        stale handoff otherwise lets the postinst hydrate from the public
        channel while the gate claims it proved the selected graph.
        """
        recorded = self._docker.shell_capture(
            self._container,
            f"grep -h 'event=manifest_source' {self._settings.install_log_glob} | tail -n1",
            user=self._settings.guest_user.name,
        ).strip()
        if not recorded:
            raise GateError(
                "the installed package recorded no manifest source; the install "
                "proof cannot tell which channel it hydrated from"
            )
        if f"source={manifest}" not in recorded:
            raise GateError(
                f"the install hydrated from a channel the gate did not hand it: "
                f"{recorded}; expected source={manifest}."
            )
        self._runner.note(f"Installed product hydrated from {manifest}")

    # -- proofs ------------------------------------------------------------

    def run_install_suite(self, *, fixture_environment: Mapping[str, str]) -> None:
        self._runner.note("Running install e2e tests...")
        proof = self._environment
        self._docker.shell(
            self._container,
            f"mkdir -p {self._guest.tmp} && {self._settings.venv_python} -m pytest "
            f"{self._suite.path} -v --tb=short -o cache_dir={self._guest.pytest_cache}",
            user=self._guest.name,
            cwd=self._mount,
            env={
                "XDG_RUNTIME_DIR": self._guest.runtime_dir,
                **proof.runtime(
                    bin_src=self._settings.bin_dir,
                    asset_manifest=self._guest.asset_manifest,
                    source_cli=self._settings.source_cli,
                ),
                "UV_PROJECT_ENVIRONMENT": self._settings.venv,
                "TMPDIR": self._guest.tmp,
                **fixture_environment,
            },
        )

    def prove_installed_guest(self, package: str, *, manifest: str) -> None:
        """Boot real guests from the installed package; it needs no publisher."""
        self._runner.note("Booting guests from the installed package (doctor, Winterfell)...")
        self._docker.shell(
            self._container,
            f"{self._settings.venv_python} -m {release_installed_probe.__name__} "
            f'--package "{package}" --manifest-url "{manifest}" '
            f"--evidence-dir {self._layout.glowup_evidence}/installed-package",
            user=self._guest.name,
            cwd=self._mount,
            env={
                "XDG_RUNTIME_DIR": self._guest.runtime_dir,
                "UV_PROJECT_ENVIRONMENT": self._settings.venv,
                **referenceimage.environment(self._config),
            },
        )

    def prove_glowup(
        self, package: str, *, installed_updates: bool, fixture_environment: Mapping[str, str],
        preview_arguments: tuple[str, ...] = (),
    ) -> None:
        """Install, channel switch, and upgrade against the installed package.

        Without a bootable guest and a trusted HTTPS endpoint this still
        proves Linux package and channel assembly; it skips the install half
        rather than pretending to have run it.
        """
        if self._pairing is not None and not installed_updates:
            raise ValueError("exact installed pairing requires a bootable guest and HTTPS")
        if installed_updates:
            self._runner.note(
                "Running Linux native release glow-up (install, channel switch, upgrade)..."
            )
        else:
            self._runner.note("Validating Linux package/channel assembly without installed updates...")
        glowup = (
            f"{self._settings.venv_python} {self._suite.glowup_script} "
            f'--input-deb "{package}" '
            f'--bin-dir {self._settings.bin_dir} --assets-dir "{self._layout.assets}" '
            f"--work-dir {self._layout.glowup} --package-ready "
            f"--evidence-dir {self._layout.glowup_evidence} "
            f"--source-commit {self._source_commit}"
        )
        if self._pairing is not None:
            glowup += " " + shlex.join(self._pairing.arguments())
        if preview_arguments:
            glowup += " " + shlex.join(preview_arguments)
        self._docker.shell(
            self._container,
            glowup if installed_updates else f"{glowup} --skip-install",
            user=self._guest.name,
            cwd=self._mount,
            env={
                "XDG_RUNTIME_DIR": self._guest.runtime_dir,
                "UV_PROJECT_ENVIRONMENT": self._settings.venv,
                **referenceimage.environment(self._config),
                **fixture_environment,
            },
        )
        self._runner.note(
            f"Local release glow-up evidence: {self._config.path(self._layout.glowup_evidence)}"
        )

    def validate_macos_glowup(self, report: str | None, *, cargo_toml: Path) -> None:
        self._runner.note("Validating the native macOS installed doctor/Winterfell proof...")
        if not report:
            raise GateError(
                "macOS install rail requires the native glow-up report from this module"
            )
        self._runner.script(
            self._suite.macos_report_check,
            "--report",
            report,
            "--cargo-toml",
            cargo_toml,
        )


def macos_report(config, environ: Mapping[str, str] | None = None) -> str | None:
    """Where the native macOS glow-up proof left its report, if it ran.

    Two ways in, and it only ever had one. A release lane produces the report
    in another job and hands it over by variable; a local gate produces it in
    the `macos-package` step immediately before this one, which writes it at
    the configured path and exports nothing.

    So the variable was read, nothing set it, and every complete local gate on
    macOS failed at its very last step with "requires the native glow-up report
    from this module" -- while the report sat exactly where `[modules]` said it
    would. Returning `None` when neither exists keeps the refusal for the case
    it was written for: the proof genuinely did not run.
    """
    source = os.environ if environ is None else environ
    handed = (source.get(config.modules.macos_report_variable) or "").strip()
    if handed:
        return handed
    written = cachelayout.stage_path(config, "release-proofs") / config.modules.macos_glowup_report
    return str(written) if written.is_file() else None
