"""Dispatch one release family for a locally qualified immutable source commit.

The selected commit is prepared on main and proved by a passing
`just test <commit>` before this command starts. The gate runs solely from its
detached full-SHA prefix; it may create immutable transport/version refs, but
it never edits tracked source.
"""

from __future__ import annotations

import os
from pathlib import Path

from .actions import Run, Script
from .command import GateCommand
from .config import GateConfig
from .errors import GateError
from .execution import Kind, Needs, Speed, step
from .fileactions import MakeDir
from .plan import Plan
from .releasedispatch import QualifiedRelease
from .sourcecommit import SourceCommit


def _checkout(config: GateConfig) -> Path:
    """The detached immutable repository this release qualifies and dispatches."""
    return config.root


def _require_channel(config: GateConfig, channel: str) -> None:
    if channel not in config.package.channels:
        raise GateError(
            f"unknown channel {channel!r}; expected one of {', '.join(config.package.channels)}"
        )


class ReleaseBinariesCommand(
    QualifiedRelease,
    GateCommand,
    name="release-binaries",
    help="release packages for one channel from a locally qualified commit",
):
    exclusive = True
    publishes = True
    uses_qualification = True

    @classmethod
    def add_arguments(cls, parser) -> None:
        parser.add_argument("channel")
        parser.add_argument("source_commit", type=SourceCommit)
        parser.add_argument(
            "--force",
            choices=("true", "false"),
            default="false",
            help="operator-approved release without local journal or clean tree; retain source guards and hosted qualification",
        )

    def source_commit(self) -> SourceCommit:
        return self._args.source_commit

    def plan(self) -> Plan:
        plan = Plan(self.name)
        config = self._config
        settings = config.release
        channel = self._args.channel
        checkout = _checkout(config)

        _require_channel(config, channel)

        clean = self._worktree_steps(plan, self.source_commit())
        accepted = self._qualification_steps(plan, self.source_commit(), after=clean)
        # A nightly here publishes nothing, and the daily security audit already
        # reports the same advisories. Refusing only stopped the rehearsal: for
        # weeks it never reached a build. The runtime lane publishes, so it keeps
        # the refusal.
        if channel not in settings.unattended_channels:
            accepted = self._live_advisory_proof(plan, after=accepted)
        accepted = self._forced_source_proof(plan, after=accepted)
        checked = plan.add(
            step(
                "source.remote-main",
                Script(
                    config,
                    settings.source,
                    str(self.source_commit()),
                    "--ref-template",
                    settings.source_ref_template,
                    "--check",
                    root=checkout,
                    outside_sandbox=True,
                ),
                kind=Kind.STATIC_TEST,
                needs=frozenset({Needs.NETWORK}),
                speed=Speed.FAST,
            ),
            after=accepted,
        )
        prepared = plan.add(
            step(
                "precheck",
                Script(
                    config,
                    *settings.notes,
                    channel,
                    str(self.source_commit()),
                    root=checkout,
                    outside_sandbox=True,
                ),
                MakeDir(config.path(settings.preflight_dir)),
                kind=Kind.STATIC_TEST,
                speed=Speed.FAST,
            ),
            after=(checked,),
        )

        fetched = plan.add(
            step(
                "channel-source",
                Script(
                    config,
                    settings.fetch_manifest,
                    "--channel",
                    channel,
                    "--repository",
                    os.environ.get(settings.repository_variable, settings.default_repository),
                    "--require-runtime",
                    "--output",
                    settings.channel_source,
                    outside_sandbox=True,
                ),
                kind=Kind.STATIC_TEST,
                needs=frozenset({Needs.NETWORK}),
                speed=Speed.FAST,
            ),
            after=(prepared,),
        )
        published = plan.add(
            step(
                "source.publish-ref",
                Script(
                    config,
                    settings.source,
                    str(self.source_commit()),
                    "--ref-template",
                    settings.source_ref_template,
                    root=checkout,
                    outside_sandbox=True,
                ),
                kind=Kind.PUBLISH,
                needs=frozenset({Needs.NETWORK}),
                speed=Speed.FAST,
            ),
            after=(fetched,),
        )
        plan.add(
            step(
                "release",
                Script(
                    config,
                    settings.binaries,
                    channel,
                    str(self.source_commit()),
                    root=checkout,
                    outside_sandbox=True,
                ),
                kind=Kind.PUBLISH,
                needs=frozenset({Needs.NETWORK}),
                speed=Speed.SLOW,
            ),
            after=(published,),
        )
        return plan


class ReleaseAssetsCommand(
    QualifiedRelease,
    GateCommand,
    name="release-assets",
    help="release the VM runtime assets for one channel from a locally qualified commit",
):
    exclusive = True
    publishes = True
    uses_qualification = True

    @classmethod
    def add_arguments(cls, parser) -> None:
        parser.add_argument("channel")
        parser.add_argument("source_commit", type=SourceCommit)
        parser.add_argument(
            "--force",
            choices=("true", "false"),
            default="false",
            help="operator-approved release without local journal or clean tree; retain source guards and hosted qualification",
        )

    def source_commit(self) -> SourceCommit:
        return self._args.source_commit

    def plan(self) -> Plan:
        plan = Plan(self.name)
        config = self._config
        settings = config.release
        checkout = _checkout(config)

        # Checked in milliseconds. This command spends a complete gate before
        # it publishes, so a channel that is wrong is worth discovering now
        # rather than forty minutes from now.
        _require_channel(config, self._args.channel)

        clean = self._worktree_steps(plan, self.source_commit())
        accepted = self._qualification_steps(plan, self.source_commit(), after=clean)
        accepted = self._live_advisory_proof(plan, after=accepted)
        accepted = self._forced_source_proof(plan, after=accepted)
        checked = plan.add(
            step(
                "source.remote-main",
                Script(
                    config,
                    settings.source,
                    str(self.source_commit()),
                    "--ref-template",
                    settings.source_ref_template,
                    "--check",
                    root=checkout,
                    outside_sandbox=True,
                ),
                MakeDir(config.path(settings.preflight_dir)),
                kind=Kind.STATIC_TEST,
                needs=frozenset({Needs.NETWORK}),
                speed=Speed.FAST,
            ),
            after=accepted,
        )
        published = plan.add(
            step(
                "source.publish-ref",
                Script(
                    config,
                    settings.source,
                    str(self.source_commit()),
                    "--ref-template",
                    settings.source_ref_template,
                    root=checkout,
                    outside_sandbox=True,
                ),
                kind=Kind.PUBLISH,
                needs=frozenset({Needs.NETWORK}),
                speed=Speed.FAST,
            ),
            after=(checked,),
        )
        plan.add(
            step(
                "release",
                # In the checkout for the same reason as the binary lane's:
                # this authors an immutable publication and dispatches a
                # workflow, and it must do that from the repository being
                # released rather than from a tree about to be reclaimed.
                Run(
                    [
                        *settings.assets,
                        "--channel",
                        self._args.channel,
                        "--source-commit",
                        str(self.source_commit()),
                    ],
                    cwd=checkout,
                    outside_sandbox=True,
                ),
                kind=Kind.PUBLISH,
                needs=frozenset({Needs.NETWORK}),
                speed=Speed.SLOW,
            ),
            after=(published,),
        )
        return plan
