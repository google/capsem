"""Replay a release lane's exact inputs in the sealed install container."""

from __future__ import annotations

import os
from collections.abc import Iterable
from pathlib import Path

from . import referenceimage
from .actions import Call
from .config import GateConfig
from .docker import Docker
from .errors import GateError
from .execution import Kind, Needs, Speed, Step, step
from .fileactions import make_dir, remove
from .installcontainer import InstallContainer
from .installfixture import transition_preview
from .opacity import CallJustification, Effect, OpaqueKind, machine_effects
from .proc import Runner
from .sourcecommit import source_commit_for_checkout


def preview_pairing_inputs(config: GateConfig) -> tuple[tuple[Path, ...], dict[str, str]]:
    pairing = config.modules.release_pairing
    sources = (
        pairing.before_manifest,
        pairing.after_manifest,
        pairing.before_release_inputs,
        pairing.after_release_inputs,
        pairing.before_package,
        pairing.candidate_runtime_publication,
    )
    environment = {name: os.environ.get(name, "").strip() for name in pairing.variables}
    missing = [name for name, value in environment.items() if not value]
    if missing:
        raise GateError(f"preview replay requires exact release pairing inputs: {', '.join(missing)}")
    paths = []
    for name in sources:
        value = os.environ.get(name, "").strip()
        if value:
            try:
                path = config.path(value).resolve(strict=True)
            except OSError as error:
                raise GateError(f"preview release input {name} is unreadable: {error}") from error
            environment[name] = str(path)
            paths.append(path)
    publication_base = os.environ.get(pairing.publication_base, "").strip()
    if publication_base:
        environment[pairing.publication_base] = publication_base
    return _mount_roots(paths), environment


def suite_pairing_inputs(config: GateConfig) -> tuple[tuple[Path, ...], dict[str, str]]:
    """The pairing an install suite was given; main's suite has none.

    It proves updates against synthetic metadata. A release lane also replays
    its exact packages, and a partial selection is refused, not ignored.
    """
    variables = config.modules.release_pairing.variables
    if not any(os.environ.get(name, "").strip() for name in variables):
        return (), {}
    return preview_pairing_inputs(config)


def _mount_roots(paths: Iterable[Path]) -> tuple[Path, ...]:
    mounts: list[Path] = []
    for path in sorted(set(paths), key=lambda path: (len(path.parts), path)):
        if not any(path.is_relative_to(mounted) for mounted in mounts):
            mounts.append(path)
    return tuple(mounts)


def _run_preview(config: GateConfig, runner: Runner, package: str) -> None:
    settings = config.install
    with transition_preview(settings, config.root) as preview:
        if preview is None:
            raise GateError(f"missing {settings.preview.release_url} for the planned release preview")
        inputs, pairing = preview_pairing_inputs(config)
        archive = config.path(package).resolve(strict=True)
        references = {
            name: str(Path(path).resolve())
            for name, path in referenceimage.environment(config).items()
        }
        mounts = _mount_roots((*inputs, archive, *(Path(path) for path in references.values())))
        container = InstallContainer(runner, inputs=mounts)
        options = container.runtime_options()
        if not container.boots_a_guest:
            raise GateError("installed release preview requires a native Linux guest")
        container.select_release_fixture(preview=preview)
        evidence = Path(settings.layout.glowup_evidence) / "package"
        evidence_path = config.path(str(evidence))
        remove(evidence_path)
        make_dir(evidence_path)
        command = [
            settings.venv_python,
            str(Path(settings.mount) / settings.suite.glowup_script),
            "--input-deb",
            str(archive),
            "--evidence-dir",
            str(Path(settings.mount) / evidence),
            "--source-commit",
            str(source_commit_for_checkout(config.root)),
            *preview.arguments(),
        ]
        try:
            container.start(options=options)
            Docker(runner).exec(
                container.name,
                command,
                user=settings.guest_user.name,
                env={
                    "XDG_RUNTIME_DIR": settings.guest_user.runtime_dir,
                    config.environment.install.project_environment: settings.venv,
                    **pairing,
                    **references,
                    **container.release_fixture_environment(),
                },
            )
        finally:
            try:
                container.return_paths()
            finally:
                container.stop()


def install_preview_step(config: GateConfig, package: str) -> Step:
    return step(
        "package",
        Call(
            "prove the selected release package with the exact HTTPS preview",
            lambda context: _run_preview(context.config, context.runner, package),
            justification=CallJustification(
                kind=OpaqueKind.DOMAIN_TRANSACTION,
                reason="one sealed native install, verified publisher snapshot, and private relay",
                effects=machine_effects(
                    Effect.PROCESS, Effect.FILESYSTEM, Effect.NETWORK, Effect.HOST_STATE
                ),
            ),
        ),
        contends=(config.exclusive("docker_daemon"),),
        kind=Kind.E2E,
        needs=frozenset({Needs.DOCKER, Needs.DISK, Needs.VM, Needs.NETWORK}),
        speed=Speed.SLOW,
    )
