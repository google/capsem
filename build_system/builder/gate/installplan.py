"""Composing the install proof into a plan, and the command that runs it.

Split from `installimage`, which builds and identifies the image and was over
the three-hundred-line ceiling. The dependency runs one way -- planning needs
the image, the image knows nothing about the plan -- which is the seam that
does not become a cycle.
"""

from __future__ import annotations

from pathlib import Path

from . import hostimage, installbuilder, platforminputs, sourcecapture
from .actions import Call
from .cachecontrol import CacheControl
from .command import GateCommand
from .config import GateConfig
from .content import InstallContent, LocalInstallContent, RuntimeContent, SelectedInstallContent
from .execution import Kind, Needs, Requires, Speed, Step, step
from .install import install_step
from .installimage import (
    InstallImageStep,
    RequireInstallImage,
    _smoke,
    _step_label,
    build_source_image,
    require_local_image,
)
from .opacity import CallJustification, Effect, OpaqueKind, machine_effects
from .outside import Outside
from .plan import Plan
from .sourcestate import record_step


def fragment(plan: Plan, config: GateConfig, *, after: tuple[Step, ...] = ()) -> Step:
    """Expose the sole egress edge and both sealed phases in the gate graph."""
    # An existing candidate source boundary already precedes `after`; adding
    # those later steps back onto it would create a cycle. Standalone plans
    # still get the same root step here.
    recorded = plan.shared(record_step(config))
    # Groundwork has no ordering of its own. The cache enforcement waits for
    # both the builder and this fragment's caller; pushing `after` into a
    # shared producer lets a later consumer add a backwards edge and cycle the
    # candidate graph once another lane has already materialized the producer.
    built = hostimage.fragment(plan, config)

    cache = plan.shared(
        step(
            _step_label(InstallImageStep.CACHE),
            Call(
                "enforce Docker cache before the install helper and exact source image",
                lambda context: CacheControl(context.runner).enforce("docker", "install-preflight"),
                justification=CallJustification(
                    kind=OpaqueKind.RUNTIME_DERIVED,
                    reason="the cache policy measures and bounds Docker-owned bytes",
                    effects=machine_effects(Effect.PROCESS, Effect.FILESYSTEM, Effect.HOST_STATE),
                ),
            ),
            contends=(config.exclusive("docker_daemon"),),
            kind=Kind.E2E,
            needs=frozenset({Needs.DOCKER, Needs.DISK}),
            speed=Speed.SLOW,
        ),
        after=(built, *after),
    )

    def materialize(context) -> None:
        identity = installbuilder.materialize(context.runner, context.config)
        context.journal.note(
            f"install helper: input key {identity.input_key}; exact image {identity.image_id}; "
            f"build reference {identity.image_reference}"
        )

    materialized = plan.shared(
        step(
            _step_label(InstallImageStep.MATERIALIZE),
            Outside(
                Call(
                    "materialize locked install qualification dependencies",
                    materialize,
                    justification=CallJustification(
                        kind=OpaqueKind.RUNTIME_DERIVED,
                        reason="the exact host-builder child and helper input key resolve at run time",
                        effects=machine_effects(
                            Effect.PROCESS,
                            Effect.FILESYSTEM,
                            Effect.NETWORK,
                            Effect.HOST_STATE,
                        ),
                    ),
                )
            ),
            contends=(config.exclusive("docker_daemon"),),
            kind=Kind.E2E,
            needs=frozenset({Needs.DOCKER, Needs.DISK}),
            speed=Speed.SLOW,
        ),
        after=(cache,),
    )
    # This is the host builder's real byte consumer. The cache step orders
    # enforcement before it. Once materialization is carried, retention may
    # have reclaimed the working parent without invalidating a later resume.
    plan.edge(before=built, after=materialized, requires=Requires.ARTIFACT)

    def build(context) -> None:
        helper = installbuilder.require_current(context.runner, context.config)
        source = sourcecapture.require_recorded(context.config)
        identity = build_source_image(
            context.runner,
            context.config,
            identity=helper,
            source=source,
        )
        context.journal.note(
            f"install image: input key {identity.input_key}; exact image {identity.image_id}; "
            f"build reference {identity.image_reference}"
        )

    image = plan.shared(
        step(
            _step_label(InstallImageStep.BUILD),
            Call(
                "build the network-denied install qualification image",
                build,
                justification=CallJustification(
                    kind=OpaqueKind.RUNTIME_DERIVED,
                    reason="helper identity and source digest resolve at run time",
                    effects=machine_effects(Effect.PROCESS, Effect.FILESYSTEM, Effect.HOST_STATE),
                ),
            ),
            contends=(config.exclusive("docker_daemon"),),
            kind=Kind.E2E,
            needs=frozenset({Needs.DOCKER, Needs.DISK}),
            speed=Speed.SLOW,
            produces=(config.path(config.install.builder.source_identity_file),),
            carry_checks=(RequireInstallImage(),),
        ),
        after=(materialized, recorded),
    )

    def smoke(context) -> None:
        exact = require_local_image(context.runner, context.config)
        _smoke(context.runner, context.config, image=exact)
        context.journal.note(f"sealed install image smoke passed: exact image {exact}")

    return plan.shared(
        step(
            _step_label(InstallImageStep.SMOKE),
            Call(
                "smoke the exact install image with networking denied",
                smoke,
                justification=CallJustification(
                    kind=OpaqueKind.RUNTIME_DERIVED,
                    reason="the exact source image ID is revalidated immediately before smoke",
                    effects=machine_effects(Effect.PROCESS, Effect.HOST_STATE),
                ),
            ),
            contends=(config.exclusive("docker_daemon"),),
            kind=Kind.E2E,
            needs=frozenset({Needs.DOCKER, Needs.DISK}),
            speed=Speed.SLOW,
        ),
        after=(image,),
    )


class InstallImageCommand(
    GateCommand,
    name="install-image",
    help="materialize and smoke the sealed install qualification image",
):
    exclusive = True

    def plan(self) -> Plan:
        plan = Plan(self.name)
        fragment(plan, self._config)
        return plan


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
        # The complete plan shares the image from preflight. A standalone
        # install declares the same prerequisite here.
        image = fragment(plan, self._config)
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
