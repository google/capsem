"""The asset gate, as the four steps a graph can order.

`AssetGate` in `assets` does the work -- preflight, one lane per architecture,
the sweep, and the assembly. This turns those into a plan fragment and
registers the command, which is the same seam `packagerail`/`crosscompile` and
`debproof`/`debproofcommand` sit on: what a phase *does* against a machine and
how a graph *orders* it change for different reasons.

The two lanes hold Docker `shared`, because they must overlap to fit a hosted
runner's lifetime, while every other Docker step holds it exclusively. That was
a thread pool the plan could not see, order against, or attribute a failure to.
"""

from __future__ import annotations

from dataclasses import replace

from . import assetdependencies, assetreceipt, crossexec, hostbuild, hostpackage, initrd
from .actions import Action, Call
from .assetlanes import RequireLaneReceipts, SealPackedReceipts, SelectLanes, lane_assets
from .assets import AssetGate
from .command import GateCommand
from .execution import Kind, Needs, Speed, step
from .imagebases import (
    MaterializeAssetTools,
    MaterializeRustBuilders,
    Prefetch,
    RequireAssetTools,
    RequireRustBuilders,
    required_rust_builder_names,
)
from .opacity import CallJustification, Effect, OpaqueKind, machine_effects
from .plan import Plan
from .testmodules import InWorkspace

#: One reason per phase of the asset gate. Hoisted so the plan below reads as
#: a plan rather than as four paragraphs of justification.
PREFLIGHT = "reads daemon capacity and clears derived output while retaining isolated lane caches"
LANE = "one architecture's build lane: several builder invocations that only mean anything together"
SWEEP = "which containers the lanes left behind is only knowable once they have run"
ASSEMBLE = "merge, publish, materialise and boot the runtime, as one indivisible assembly"


def _because(kind: OpaqueKind, reason: str, *effects: Effect) -> CallJustification:
    return CallJustification(kind=kind, reason=reason, effects=machine_effects(*effects))


def fragment(plan, config, *, after: tuple = ()):
    """The asset phase, as steps the plan can see.

    `sweep` runs after both lanes whatever they did, because the scheduler
    skips a step only when something it depends on failed -- and this depends
    on the lanes finishing, not on their succeeding.
    """
    phase = plan.phase("assets")
    exclusive = (config.exclusive("docker_daemon"),)
    preflight = Call(
        "run container preflight, check capacity, and retain only isolated lane caches",
        lambda ctx: AssetGate(ctx.runner).preflight(),
        justification=_because(
            OpaqueKind.RUNTIME_DERIVED, PREFLIGHT, Effect.PROCESS, Effect.FILESYSTEM
        ),
    )
    lanes = _lanes(phase, config, tuple(config.architectures), preflight, after=after)
    swept = phase.add(
        step(
            "sweep",
            Call(
                "remove containers the lanes left",
                lambda ctx: AssetGate(ctx.runner).sweep(),
                justification=_because(
                    OpaqueKind.RUNTIME_DERIVED,
                    SWEEP,
                    Effect.PROCESS,
                    Effect.HOST_STATE,
                ),
            ),
            contends=exclusive,
            kind=Kind.PACKAGE,
            needs=frozenset({Needs.DOCKER, Needs.DISK}),
            speed=Speed.SLOW,
        ),
        after=lanes,
    )
    targets = {
        name: (lane_assets(config, config.arch(name)) / name / config.artifacts.initrd,)
        for name in config.architectures
    }
    packed_step = initrd.repack_step(config, targets)
    packed = phase.add(
        replace(
            packed_step,
            actions=(*packed_step.actions, SealPackedReceipts(config)),
            carry_checks=(
                RequireLaneReceipts(
                    config,
                    tuple(config.architectures.values()),
                    stages=assetreceipt.PACKED_STAGES,
                ),
            ),
        ),
        after=(swept,),
    )
    built = hostbuild.add(
        phase,
        config,
        label="build-host-binaries",
        after=(packed,),
    )
    signed = phase.add(
        hostpackage.sign_step(config, label="sign-host-binaries"),
        after=(built,),
    )
    return phase.add(
        step(
            "assemble",
            Call(
                "merge, publish, materialise and boot the runtime",
                lambda ctx: AssetGate(ctx.runner).assemble(),
                justification=_because(
                    OpaqueKind.DOMAIN_TRANSACTION,
                    ASSEMBLE,
                    Effect.PROCESS,
                    Effect.FILESYSTEM,
                ),
            ),
            contends=exclusive,
            kind=Kind.PACKAGE,
            needs=frozenset({Needs.DOCKER, Needs.DISK}),
            speed=Speed.SLOW,
        ),
        after=(signed,),
    )


def _lanes(phase, config, names: tuple[str, ...], *preflight: Action, after: tuple = ()):
    """The named architectures' build lanes, behind the inputs they share."""
    rust_builders = required_rust_builder_names(config, names)
    ready = phase.add(
        step(
            "preflight",
            Prefetch(names, rust_names=rust_builders, asset_tools=True),
            *preflight,
            MaterializeRustBuilders(rust_builders),
            MaterializeAssetTools(),
            contends=(config.exclusive("docker_daemon"),),
            carry_checks=(RequireRustBuilders(rust_builders), RequireAssetTools()),
            kind=Kind.PACKAGE,
            needs=frozenset({Needs.DOCKER, Needs.DISK}),
            speed=Speed.SLOW,
        ),
        after=after,
    )
    dependencies = phase.add(
        assetdependencies.dependency_step(config, names, config.imagebuild.lane_templates),
        after=(ready,),
    )
    return tuple(
        phase.add(
            step(
                f"build.{name}",
                Call(
                    f"build the runtime assets for {name}",
                    _lane(name),
                    justification=_because(
                        OpaqueKind.DOMAIN_TRANSACTION, LANE, Effect.PROCESS, Effect.FILESYSTEM
                    ),
                ),
                contends=(config.shared("docker_daemon"),),
                carry_checks=(RequireLaneReceipts(config, (config.arch(name),)),),
                kind=Kind.PACKAGE,
                needs=frozenset({Needs.DOCKER, Needs.DISK}),
                speed=Speed.SLOW,
            ),
            after=(dependencies,),
        )
        for name in names
    )


def _lane(arch_name: str):
    def perform(context) -> None:
        AssetGate(context.runner).lane(arch_name)

    return perform


class AssetsCommand(
    GateCommand, name="assets", help="build the VM runtime assets and boot them"
):
    exclusive = True

    def plan(self) -> Plan:
        plan = Plan(self.name)
        fragment(plan, self._config)
        return plan


class AssetLaneCommand(
    InWorkspace,
    GateCommand,
    name="asset-lane",
    help="build one architecture's lane natively, or require one that was handed over",
):
    """One lane of `assets`, on a machine that runs its architecture natively.

    The other architecture's rootfs builds under emulation, three times slower
    than on its own hardware. What crosses between the machines is the lane's
    own receipt: `--require` recomputes the source identity and every output
    digest here, and the complete gate then reuses exactly that lane.
    """

    outside_egress = True

    @classmethod
    def add_arguments(cls, parser) -> None:
        parser.add_argument("arch")
        parser.add_argument(
            "--require",
            action="store_true",
            help="build nothing; fail unless a valid lane for this exact source is present",
        )

    def plan(self) -> Plan:
        plan = Plan(self.name)
        config = self._config
        arch = config.arch(self._args.arch)
        phase = plan.phase("assets")
        if self._args.require:
            phase.add(
                step(
                    f"require.{arch.name}",
                    SelectLanes(config),
                    RequireLaneReceipts(config, (arch,), stages=assetreceipt.BUILD_STAGES),
                    kind=Kind.STATIC_TEST,
                    needs=frozenset({Needs.DISK}),
                    speed=Speed.FAST,
                )
            )
            return plan
        prepare = Call(
            "check capacity and retain only isolated lane caches",
            lambda ctx: AssetGate(ctx.runner).prepare(),
            justification=_because(
                OpaqueKind.RUNTIME_DERIVED, PREFLIGHT, Effect.PROCESS, Effect.FILESYSTEM
            ),
        )
        _lanes(phase, config, (arch.name,), crossexec.Require((arch.name,)), prepare)
        return plan
