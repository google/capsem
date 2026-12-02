"""Install the exact package about to be published, and prove it works.

Deliberately the *release-mode* package the package rail already produced.
Rebuilding a debug package here would both waste that work and prove bytes
that can never be published.

This file is the order. Every step below depends on the one before it, and the
one the shell got wrong was the handoff: `capsem-admin` authors the release
graph and ships *inside* the package under test, so the shell installed first
and authored afterwards -- leaving the postinst with no manifest to read. It
does not fail in that case. It silently hydrates from the URL baked into the
package, so the whole-world local proof was reaching `release.capsem.org`, and
broke when those public artifacts were retired. See `releasegraph`.
"""

from __future__ import annotations

from pathlib import Path

from . import cachelayout, installplan, platforminputs, platformproof, referenceimage
from . import config as gate_config
from .actions import Call
from .cachecontrol import CacheControl
from .command import GateCommand
from .content import InstallContent, LocalInstallContent, RuntimeContent, SelectedInstallContent
from .docker import Docker
from .dockermount import container_path
from .errors import GateError
from .execution import Kind, Needs, Speed, step
from .fileactions import make_dir, remove
from .installcontainer import InstallContainer
from .installfixture import (
    INSTALL_PREVIEW_SOCKET_ENV,
    INSTALL_PREVIEW_URL_ENV,
    PreviewInstallFixture,
    transition_preview,
)
from .installpairing import NativePairing
from .installproof import InstallProof, macos_report
from .opacity import CallJustification, Effect, OpaqueKind, machine_effects
from .pairedpreview import preview_pairing_inputs
from .plan import Plan
from .proc import Runner
from .releasegraph import ReleaseGraph
from .sourcecommit import SourceCommit, source_commit_for_checkout
from .versions import workspace_version


class InstallGate:
    """One run of the native install and glow-up proof."""

    def __init__(
        self,
        runner: Runner,
        *,
        content: InstallContent | None = None,
        macos_glowup_report: str | None = None,
        source_commit: SourceCommit,
        glowup_pairing: NativePairing | None = None,
        preview: PreviewInstallFixture | None = None,
    ) -> None:
        self._runner = runner
        self._config = gate_config.for_root(runner.root)
        self._settings = self._config.install
        self._layout = self._settings.layout
        self._cache = CacheControl(runner)
        self._content = content
        self._preview = preview
        paths, self._preview_pairing = preview_pairing_inputs(self._config) if preview else ((), {})
        # The installed proof boots the reference image from its verified
        # layout, mounted read-only at its own path.
        self._container = InstallContainer(
            runner,
            content=content,
            inputs=(
                *referenceimage.inputs(self._config),
                *(glowup_pairing.mounts if glowup_pairing else ()),
                *paths,
            ),
        )
        self._proof = InstallProof(
            runner,
            self._config,
            source_commit=source_commit,
            pairing=glowup_pairing,
        )
        self._graph = ReleaseGraph(Docker(runner), self._config, source_commit=source_commit)
        self._macos_report = macos_glowup_report or None
        self.root = runner.root
        self.version = workspace_version(runner.root)
        self.arch = self._config.host_arch()

    @property
    def package(self) -> Path:
        return self._config.path(self._config.outputs.packages) / (
            f"Capsem_{self.version}_{self.arch.dpkg}.deb"
        )

    def _require_package(self) -> str:
        if not self.package.is_file() or self.package.stat().st_size == 0:
            raise GateError(
                f"missing exact release-mode Debian package: {self.package}\n"
                f"Run the package rail first: just _cross-compile {self.arch.name}"
            )
        return container_path(self.root, self.package, mount=self._settings.mount)

    # -- the run -----------------------------------------------------------

    def run(self) -> None:
        package = self._require_package()
        platformproof.prove(self._runner, self._config, self.package)
        self._require_content()
        options = self._container.runtime_options()
        self._container.require_release_fixture(preview=self._preview)

        # The rails this used to release -- `deferred-install-target` and both
        # `completed-package-*` -- are steps in the phase that composes this,
        # hanging off the builds that fill them. Released from here they had no
        # edges, so nothing could order them against another lane's work.
        # A failed site overlay can leave write-only partial HTML on a macOS
        # bind mount. The host owns this generated tree, so clear it before the
        # container exists; runtime artifacts are regenerated from the manifest.
        remove(self._config.path(self._layout.channel))
        evidence = self._config.path(self._layout.glowup_evidence)
        remove(evidence)
        make_dir(evidence)

        try:
            self._container.require_rosetta()
            self._cache.enforce("docker", "install")
            self._container.start(options=options)
            self._prove(package)
        except GateError:
            self._container.capture_storage_failure()
            raise
        finally:
            # Ordered: clear the handoff before the container goes, or the next
            # install in this checkout inherits a request pointing at a graph
            # that no longer exists.
            try:
                self._graph.clear_handoff()
            finally:
                try:
                    self._container.return_paths()
                finally:
                    try:
                        self._container.stop()
                    finally:
                        self._cache.prune(best_effort=True)

        self._container.verify_rosetta_survived()

    def _require_content(self) -> None:
        if self._content is None:
            raise GateError(
                "install proof requires one selected runtime content bundle; "
                "pass --selected-content-root for manifest-selected content"
            )
        arches = None
        if isinstance(self._content, SelectedInstallContent):
            arches = (self.arch,)
            self._content.require_complete(self._config, arches=arches)
            self._runner.script(
                self._config.modules.verify_inputs_script,
                "--input-dir",
                self._content.inputs(self._config),
            )
            return
        self._content.content.require_complete(self._config, arches=arches)

    def _prove(self, package: str) -> None:
        packaged = self._proof.packaged_version(package)
        if packaged != self.version:
            raise GateError(
                f"{self.package.name} declares version {packaged}, but this "
                f"checkout is {self.version}"
            )

        self._runner.note("Staging real runtime assets for installed VM proofs...")
        self._stage()

        # Before dpkg, and from the package under test: this breaks the circle
        # between the selected runtime graph and the exact binary being
        # qualified. Even release-selected runtime content needs this graph;
        # handing its raw projection to postinst would leave the package URL
        # public and make network-none fail for the wrong reason.
        self._runner.note("Authoring exact candidate manifest for the installed package...")
        self._graph.author_exact_package(
            package=package,
            version=self.version,
            assets_manifest=f"{self._layout.assets}/{self._settings.manifest_name}",
            candidate_base=f"{self._settings.mount}/{self._layout.packages}",
            assets_dir=self._layout.assets,
            channel=self._settings.channel,
            manifest_version=self._settings.manifest_version,
            out_dir=self._layout.channel,
        )

        # The manifest handed over, read back from what the postinst recorded.
        self._proof.install(package, expected=self.version, manifest=self._graph.handed_off)
        self._container.verify_vm_device_access()
        self._graph.clear_handoff()

        # The Linux CI container chowns the bind-mounted checkout to uid 1000 so
        # its non-root build can write there. Hand the host-owned storage ledger
        # back before invoking the host controller; cleanup restores the rest.
        state = cachelayout.stage_relative_path(self._config, "state")
        self._container.hand_back(f"{self._settings.mount}/{state}")
        # Recheck owned usage after package installation, before VM fixtures.
        self._cache.enforce("docker", "install")

        fixture_environment = self._container.release_fixture_environment()
        suite_environment = self._preview.install_suite_environment() if self._preview else fixture_environment
        self._proof.run_install_suite(fixture_environment=suite_environment)
        if not self._container.boots_a_guest:
            self._proof.validate_macos_glowup(
                self._macos_report,
                cargo_toml=self._config.path(self._config.versions.cargo_manifest),
            )
        self._proof.prove_glowup(
            package,
            boots_a_guest=self._container.boots_a_guest,
            fixture_environment={**self._preview_pairing, **fixture_environment},
            preview_arguments=self._preview.arguments() if self._preview and self._container.boots_a_guest else (),
        )

    def _stage(self) -> None:
        """Stage the paired cohort and prepare its checked local graph root."""
        content = self._content
        if content is None:
            raise GateError("install content was not validated before staging")
        if isinstance(content, SelectedInstallContent):
            self._proof.verify_selected_inputs(content.inputs(self._config))
        self._proof.stage_content(content.content)
        self._proof.start_local_server()


def install_step(config, *, content: InstallContent):
    """Install the exact package and prove the installed product.

    Claims the Docker daemon explicitly. It always drove a privileged container
    and a storage rail; composed into a larger plan there is no per-command
    machine lock left to make that true by accident.
    """
    return step(
        "install",
        Call(
            "install the exact package and prove the installed product",
            lambda context: _install(context, content=content),
            justification=CallJustification(
                kind=OpaqueKind.DOMAIN_TRANSACTION,
                reason="install the exact package and prove the installed product, as one transaction",
                effects=machine_effects(
                    Effect.PROCESS,
                    Effect.FILESYSTEM,
                    Effect.NETWORK,
                    Effect.HOST_STATE,
                ),
            ),
        ),
        contends=(config.exclusive("docker_daemon"),),
        kind=Kind.E2E,
        needs=frozenset({Needs.DOCKER, Needs.DISK}),
        speed=Speed.SLOW,
    )


class InstallCommand(
    GateCommand,
    name="install",
    help="install the exact release package and prove it works",
):
    exclusive = True

    @classmethod
    def add_arguments(cls, parser) -> None:
        parser.add_argument(
            "--selected-content-root",
            help="content root already selected from a release manifest",
        )

    def plan(self) -> Plan:
        plan = Plan(self.name)
        # Own the sealed image prerequisite. In the complete plan this shares
        # the static preflight step; standalone install builds it once here.
        image = installplan.fragment(plan, self._config)
        platforms = plan.shared(platforminputs.prepare_step(self._config))
        selected = getattr(self._args, "selected_content_root", None)
        if selected:
            root = Path(selected)
            root = root if root.is_absolute() else self._config.path(str(root))
            content: InstallContent = SelectedInstallContent(
                RuntimeContent.isolated(self._config, root)
            )
        else:
            content = LocalInstallContent(RuntimeContent.standalone(self._config))
        plan.add(install_step(self._config, content=content), after=(image, platforms))
        return plan


def _install(context, *, content: InstallContent) -> None:
    config = context.config
    with transition_preview(
        config.install, config.root,
        url_variable=INSTALL_PREVIEW_URL_ENV,
        socket_variable=INSTALL_PREVIEW_SOCKET_ENV,
    ) as preview:
        InstallGate(
            context.runner,
            content=content,
            macos_glowup_report=macos_report(config),
            source_commit=source_commit_for_checkout(config.root),
            preview=preview,
        ).run()
