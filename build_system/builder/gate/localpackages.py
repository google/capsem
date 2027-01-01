"""Building the local Linux packages, one per architecture, and proving one.

The builds read nothing from each other, and only the native package can be
installed here. So two machines may share them: one builds and installs its own
architecture, and the other builds every architecture that is not its own. Each
half is named relative to the machine, never by a list, so an architecture
added to the gate lands in one of them.
"""

from __future__ import annotations

from . import (
    assetplan,
    crosscompile,
    host,
    hostpackage,
    install,
    installplan,
    managedrestart,
    referenceimage,
)
from .actions import Call, Script
from .config import Arch, GateConfig
from .content import LocalInstallContent, RuntimeContent
from .execution import Kind, Needs, Speed, Step, step
from .opacity import CallJustification, OpaqueKind, machine_effects
from .plan import Plan

NATIVE = "native"
FOREIGN = "foreign"


def selected(config: GateConfig, packages: str | None = None) -> tuple[Arch, ...]:
    """The architectures one half builds; both halves are every architecture."""
    everything = tuple(config.architectures.values())
    if packages is None:
        return everything
    return tuple(arch for arch in everything if (arch == config.host_arch()) is (packages == NATIVE))


def foreign(plan: Plan, config: GateConfig) -> Step:
    """Build and inventory the packages this machine cannot install."""
    arches, content = selected(config, FOREIGN), RuntimeContent.built(config)
    phase = plan.phase("glowup")
    verified = phase.add(content_step(config, content), after=(assetplan.fragment(plan, config),))
    built = _builds(plan, config, arches, content=content, after=(verified,))
    return phase.add(hostpackage.sbom_step(config, arches), after=built)


def content_step(config: GateConfig, content: RuntimeContent, *, arches: tuple | None = None) -> Step:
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


def _builds(
    plan: Plan, config: GateConfig, arches: tuple[Arch, ...], *, content: RuntimeContent, after: tuple
) -> tuple:
    """One package after another: each takes the machine's Docker alone."""
    previous = after
    for arch in arches:
        # The final install step below authors a checked local release graph
        # before installing the exact native package and running the broader
        # install/glow-up proof. Letting the narrower package phase hydrate
        # from mutable public stable first makes a broken channel impossible
        # to recover through either supported release command.
        built = crosscompile.fragment(
            plan,
            config,
            arch,
            content=content,
            after=previous,
            defer_proof=True,
        )
        # Content-keyed images and BuildKit layers remain reusable across both
        # architectures. The old intermediate steps removed named volumes no
        # lane mounts, so they were pure graph and process overhead.
        previous = (built,)
    return previous


def build_and_prove(
    plan: Plan,
    phase,
    config: GateConfig,
    after: tuple,
    *,
    content: RuntimeContent,
    runtime: Step | None = None,
    waits_for: tuple[Step, ...] = (),
    arches: tuple[Arch, ...],
) -> Step:
    """Build `arches`, then install the native one among them."""
    verified = phase.add(content_step(config, content), after=after, waits_for=waits_for)
    # This proof consumes the prepared host binaries and manifest, not either
    # cross-compiled package. Reject broken startup before those expensive builds.
    native = managedrestart.fragment(
        plan, config, after=(verified, *filter(None, (runtime,))), content=content
    )
    previous = _builds(plan, config, arches, content=content, after=(native,))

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
    sbom = phase.add(hostpackage.sbom_step(config, arches), after=previous)
    exact_install_image = installplan.fragment(plan, config)
    return phase.add(
        install.install_step(config, content=LocalInstallContent(content)),
        after=(sbom, exact_install_image),
    )
