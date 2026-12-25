"""The module that packages, installs, and proves an upgrade transition.

Both lanes live here: the release lane proves a package pulled by digest, and
the local lane builds one per architecture and proves that.
"""

from __future__ import annotations

from . import (
    crosscompile,
    host,
    hostpackage,
    install,
    installplan,
    managedrestart,
    module_artifacts,
    platforminputs,
    platformproof,
    referenceimage,
    runtimeprepare,
)
from .actions import Call, Script
from .command import GateCommand
from .config import GateConfig
from .content import LocalInstallContent, RuntimeContent
from .execution import Kind, Needs, Speed, Step, step
from .opacity import CallJustification, OpaqueKind, machine_effects
from .pairedpreview import install_preview_step
from .plan import Plan
from .qualification import Qualification
from .testmodules import InWorkspace


class GlowupModule(
    InWorkspace,
    GateCommand,
    name="test-glowup",
    help="build the release packages and prove an install upgrades cleanly",
):
    """Prove a selected package or build and prove the local native packages."""

    uses_qualification = True
    outside_egress = True

    def plan(self) -> Plan:
        plan = Plan(self.name)
        if self.qualification.pulled:
            glowup(plan, self._config, qualification=self.qualification)
        else:
            built = module_artifacts.artifacts(plan, self._config, qualification=self.qualification)
            runtime = None
            if host.on_macos():  # the managed-restart proof runs the signed host binaries
                runtime = runtimeprepare.prepare(plan, self._config, guest=False, after=(built,)).ready
            glowup(
                plan, self._config, qualification=self.qualification, after=(built,),
                local_content=RuntimeContent.built(self._config), runtime=runtime,
            )
        return plan


def glowup(
    plan: Plan,
    config: GateConfig,
    *,
    qualification: Qualification,
    after: tuple[Step, ...] = (),
    staged: RuntimeContent | None = None,
    local_content: RuntimeContent | None = None,
    runtime: Step | None = None,
    waits_for: tuple[Step, ...] = (),
) -> Step:
    """Build the release packages and prove an install upgrades cleanly.

    `waits_for` is what must be off the machine first and hands nothing over:
    the installed package is worth proving whether or not a VM suite passed.
    """
    phase = plan.phase("glowup")
    platforms = plan.shared(platforminputs.prepare_step(config))
    # Declared here, not borrowed from the functional suites' prefetch: a
    # release shard keeps only what its own proofs consume.
    image = phase.add(referenceimage.prepare(config), waits_for=waits_for)
    after = (*after, platforms, image)
    if qualification.pulled:
        content = staged or RuntimeContent.standalone(config)
        native = managedrestart.fragment(plan, config, after=after, content=content, waits_for=waits_for)
        preview_image = installplan.fragment(plan, config)
        return pulled_package(
            phase, config, qualification, after, content, preview_image=preview_image, waits_for=(native,)
        )
    content = local_content or RuntimeContent.standalone(config)
    return _build_and_prove(
        plan,
        phase,
        config,
        after,
        content=content,
        runtime=runtime,
        waits_for=waits_for,
    )


def _content_step(config: GateConfig, content: RuntimeContent, *, arches: tuple | None = None) -> Step:
    """Validate the complete content before spending time packaging it."""
    targets = tuple(config.architectures.values()) if arches is None else arches
    return step(
        "content",
        Call(
            f"verify content {content.root} for {', '.join(arch.name for arch in targets)}",
            lambda _context: content.require_complete(config, arches=targets),
            justification=CallJustification(
                kind=OpaqueKind.PURE_INSPECTION,
                reason="glow-up consumes one complete asset cohort",
                effects=machine_effects(),
            ),
        ),
        kind=Kind.STATIC_TEST,
        needs=frozenset({Needs.DISK}),
        speed=Speed.FAST,
    )


# -- the release lane ------------------------------------------------------


def pulled_package(
    phase,
    config: GateConfig,
    qualification: Qualification,
    after: tuple,
    content: RuntimeContent,
    *,
    work_dir: str | None = None,
    skip_install: bool = False,
    pairing: dict[str, str] | None = None,
    preview_image: Step | None = None,
    waits_for: tuple[Step, ...] = (),
) -> Step:
    """Share input verification and platform checks between installed proofs and rehearsals."""
    glowup_dir = work_dir or config.modules.glowup_work_dir
    verified = phase.add(
        _content_step(config, content, arches=(config.host_arch(),)),
        after=after,
        waits_for=waits_for,
    )
    # Before the install proof, not after it. That proof runs on ubuntu:24.04,
    # which is exactly the glibc the binaries are built against, so it cannot
    # observe a wrong platform floor -- the 0.6.0 package declared no libc at
    # all and passed it. This is the only step that looks below the floor.
    supported = phase.add(
        platformproof.platform_step(config, qualification.package),
        after=after,
        waits_for=(verified,),
    )
    if preview_image is not None:
        assert qualification.package is not None
        installed = install_preview_step(config, qualification.package)
    else:
        installed = _glowup_step(
            config,
            "package",
            qualification,
            glowup_dir,
            content,
            skip_install=skip_install,
            pairing=pairing,
        )
    # The floor is a separate verdict on the same package, so a wrong one does
    # not hide whether the package installs.
    needed = (verified, *filter(None, (preview_image,)))
    return phase.add(installed, after=needed, waits_for=(supported,))


def _glowup_step(
    config: GateConfig,
    label: str,
    qualification: Qualification,
    work_dir: str,
    content: RuntimeContent,
    *,
    clear: tuple = (),
    skip_install: bool = False,
    pairing: dict[str, str] | None = None,
) -> Step:
    """The same script the local install proof runs, with the same arguments.

    The evidence directory is outside `work_dir` on purpose: the script writes
    its first evidence file and only then clears the work directory, so an
    evidence path underneath would be deleted by the run that wrote it.
    """
    settings = config.modules
    return step(
        label,
        Script(
            config,
            settings.glowup_script,
            "--input-deb",
            qualification.package,
            "--bin-dir",
            qualification.bin_dir,
            "--assets-dir",
            content.assets,
            "--work-dir",
            work_dir,
            "--evidence-dir",
            f"{config.workspace.evidence_dir}/{label}",
            "--package-ready",
            *(("--skip-install",) if skip_install else ()),
            # A workflow exports the pairing; a rehearsal passes it, because it
            # fabricated the cohort and is the only party that knows where it
            # put the two sides. `clear` wins on the channel-switch run, which
            # must rediscover the channel rather than inherit it -- and the two
            # never overlap, because that step is given no pairing at all.
            env=referenceimage.environment(config) | (pairing or {}) | dict.fromkeys(clear, ""),
            # Installs a system package, so it needs privileges Bubblewrap
            # denies by construction: `PR_SET_NO_NEW_PRIVS` stops sudo dead on
            # a hosted runner. Not the boundary widened for convenience -- it
            # exists to keep a dependency's build script off the network during
            # a compile, and this step compiles nothing. Every compiling step
            # stays inside it, which `test_work_graph_invariants` enforces.
            outside_sandbox=True,
        ),
        contends=(config.exclusive("docker_daemon"),),
        kind=Kind.E2E,
        # NETWORK because it escapes, which the graph invariant holds as one
        # fact stated twice; the installer fetches over loopback and apt
        # resolves runtime dependencies.
        needs=frozenset({Needs.DOCKER, Needs.DISK, Needs.NETWORK}),
        speed=Speed.SLOW,
    )


# -- the local lane --------------------------------------------------------


def _build_and_prove(
    plan: Plan,
    phase,
    config: GateConfig,
    after: tuple,
    *,
    content: RuntimeContent,
    runtime: Step | None = None,
    waits_for: tuple[Step, ...] = (),
) -> Step:
    verified = phase.add(_content_step(config, content), after=after, waits_for=waits_for)
    # This proof consumes the prepared host binaries and manifest, not either
    # cross-compiled package. Reject broken startup before those expensive builds.
    native = managedrestart.fragment(
        plan, config, after=(verified, *filter(None, (runtime,))), content=content
    )
    previous: tuple = (native,)
    for arch in config.architectures:
        # The final install step below authors a checked local release graph
        # before installing the exact native package and running the broader
        # install/glow-up proof. Letting the narrower package phase hydrate
        # from mutable public stable first makes a broken channel impossible
        # to recover through either supported release command.
        built = crosscompile.fragment(
            plan,
            config,
            config.arch(arch),
            content=content,
            after=previous,
            defer_proof=True,
        )
        # Content-keyed images and BuildKit layers remain reusable across both
        # architectures. The old intermediate steps removed named volumes no
        # lane mounts, so they were pure graph and process overhead.
        previous = (built,)

    # Both package builds and the install helper derive from the shared host
    # builder. Its typed cache owner retains the exact image across later test
    # rounds; ordinary maximum/age policy decides when it is pruned.
    if host.on_macos():
        previous = (
            phase.add(
                step(
                    "macos-package",
                    Script(
                        config,
                        config.modules.macos_glowup_script,
                        "--content-root",
                        content.root,
                        env=referenceimage.environment(config),
                        outside_sandbox=True,
                    ),
                    contends=(config.exclusive("apple_vz"),),
                    kind=Kind.E2E,
                    needs=frozenset({Needs.VM, Needs.DOCKER, Needs.DISK, Needs.NETWORK}),
                    speed=Speed.SLOW,
                ),
                after=previous,
            ),
        )
    sbom = phase.add(hostpackage.sbom_step(config), after=previous)
    exact_install_image = installplan.fragment(plan, config)
    return phase.add(
        install.install_step(config, content=LocalInstallContent(content)),
        after=(sbom, exact_install_image),
    )
