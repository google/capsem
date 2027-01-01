"""The focused developer surface aliases existing gate owners exactly."""

from __future__ import annotations

import argparse
import json
import re
from pathlib import Path

import pytest
import variables
from capsem_builder.gate import cli, focus, module_contracts
from capsem_builder.gate import config as gate_config
from capsem_builder.gate.content import RuntimeContent
from capsem_builder.gate.context import Context
from capsem_builder.gate.errors import GateError
from capsem_builder.gate.module_glowup import glowup
from capsem_builder.gate.plan import Plan
from capsem_builder.gate.qualification import BinaryQualification, LocalQualification
from helpers.gate import RecordingRunner

ROOT = Path(__file__).resolve().parents[3]


def _args(group: str, mode: str = "reuse") -> argparse.Namespace:
    return argparse.Namespace(
        group=group,
        mode=mode,
        dry_run=False,
        graph=False,
        timing=False,
        clean_build=False,
        resume_from="auto",
        stop_before=None,
        sandbox=None,
    )


@pytest.mark.parametrize(("group", "target"), sorted(focus.TARGETS.items()))
def test_each_focus_group_is_the_existing_owning_plan(group: str, target) -> None:
    runner = RecordingRunner(ROOT)
    qualification = LocalQualification(bin_dir="cache/target/cargo/debug")
    alias = focus.FocusTestCommand(runner, _args(group), qualification=qualification)
    owner_args = vars(_args(group)) | {"quick": False, "dimensions": "", "commit": "unknown"}
    owner = target(
        runner,
        argparse.Namespace(**owner_args),
        qualification=qualification,
    )

    planned, owned = alias.plan(), owner.plan()
    assert set(owned.labels) <= set(planned.labels), "the alias runs the owner's whole plan"
    for label in owned.labels:
        assert owned.after_of(label) <= planned.after_of(label), label


# Ruff, both Ty passes and the Citadel answer in seconds; a focused run that
# skipped them let a type error or a lint failure reach a 70-minute gate.
SOURCE_GUARDS = ("python.ruff", "python.ty.strict", "python.ty.relaxed", "fast.citadel")


@pytest.mark.parametrize("group", sorted(focus.TARGETS))
def test_every_focus_group_runs_the_source_guards_before_its_own_work(group: str) -> None:
    runner = RecordingRunner(ROOT)
    qualification = LocalQualification(bin_dir="cache/target/cargo/debug")
    plan = focus.FocusTestCommand(runner, _args(group), qualification=qualification).plan()
    labels = set(plan.labels)
    assert set(SOURCE_GUARDS) <= labels, sorted(labels)

    def upstream(label: str) -> set[str]:
        seen: set[str] = set()
        pending = [label]
        while pending:
            for earlier in plan.after_of(pending.pop()):
                if earlier not in seen:
                    seen.add(earlier)
                    pending.append(earlier)
        return seen

    guard_steps = set(SOURCE_GUARDS) | {label for label in labels if label.startswith("fast.")}
    for label in labels - guard_steps - {"python.ruff", "python.ty.strict", "python.ty.relaxed"}:
        assert set(SOURCE_GUARDS) <= upstream(label), f"{label} can start before the source guards pass"


def test_release_system_focus_is_source_only_and_needs_no_local_package() -> None:
    assert focus.TARGETS["release-system"] is module_contracts.ReleaseContractsModule
    plan = (
        focus.FocusTestCommand(
            RecordingRunner(ROOT),
            _args("release-system"),
            qualification=LocalQualification(bin_dir="cache/target/cargo/debug"),
        )
        .plan()
        .describe()
    )

    assert "contracts.release" in plan
    assert "contracts.build-system" in plan
    assert (
        "uv run --project build_system --frozen python -m pytest -c build_system/pyproject.toml --rootdir . build_system/tests/"
        in plan
    )
    assert "rehearsal.cohort" not in plan


def test_inspect_focus_runs_the_owned_acceptance_without_other_vm_suites() -> None:
    plan = focus.FocusTestCommand(
        RecordingRunner(ROOT), _args("inspect"),
        qualification=LocalQualification(bin_dir="cache/target/cargo/debug"),
    ).plan()
    assert "functional.pytest.inspect" in plan.labels
    assert "functional.pytest.broad" not in plan.labels
    assert not any("kingslanding" in label or "benchmark" in label for label in plan.labels)
    assert "fast.integrations.inspect-ai.build" in plan.labels
    assert plan.step_named("functional.pytest.inspect").concurrency == 2


def test_rust_focus_uses_the_configured_affected_selector() -> None:
    assert focus.TARGETS["rust"] is focus.RustAffectedCommand
    command = focus.FocusTestCommand(
        RecordingRunner(ROOT),
        _args("rust"),
        qualification=LocalQualification(bin_dir="cache/target/cargo/debug"),
    )

    rendered = command.plan().describe()
    assert command.private_checkout is False
    assert command.exclusive is True
    assert "rust.affected" in rendered
    assert command._config.devloop.rust_affected in rendered
    assert "capsem-gate" not in rendered


def test_install_focus_produces_the_complete_cohort_before_packaging(monkeypatch) -> None:
    """A native recovery manifest cost an ARM package build before x86 failed."""
    selected: list[RuntimeContent] = []
    original = RuntimeContent.built.__func__

    def observed(cls, config):
        content = original(cls, config)
        selected.append(content)
        return content

    monkeypatch.setattr(RuntimeContent, "built", classmethod(observed))
    plan = focus.FocusTestCommand(
        RecordingRunner(ROOT),
        _args("install"),
        qualification=LocalQualification(bin_dir="cache/target/cargo/debug"),
    ).plan()

    config = gate_config.load(ROOT)
    expected = original(RuntimeContent, config)
    assert selected == [expected]
    prerequisites = {"artifacts.build-chain", "platform-inputs", "glowup.reference-image"}
    assert plan.after_of("glowup.content") == prerequisites
    assert str(expected.root) in "\n".join(plan.step_named("glowup.content").render())
    waves = [{step.label for step in wave} for wave in plan.order()]
    for arch in config.architectures:
        before = next(i for i, wave in enumerate(waves) if "glowup.content" in wave)
        build = next(i for i, wave in enumerate(waves) if f"package.{arch}.build" in wave)
        assert before < build
        assert f"assets.build.{arch}" in plan.labels


def test_glowup_rejects_native_only_content_before_any_package_build(tmp_path: Path) -> None:
    config = gate_config.load(ROOT)
    content = RuntimeContent.isolated(config, tmp_path)
    content.assets.mkdir(parents=True)
    manifest = {"assets": {"current": "test", "releases": {"test": {"arches": {}}}}}
    manifest["assets"]["releases"]["test"]["arches"][config.host_arch().name] = {}
    payload = json.dumps(manifest)
    (content.assets / config.install.manifest_name).write_text(payload)
    # Supply the native files so the missing foreign declaration is decisive.
    native = content.assets / config.host_arch().name
    native.mkdir()
    for name in (*config.artifacts.bootable, *config.assets.evidence_artifacts):
        (native / name).write_bytes(b"fixture")
    plan = Plan("glowup-early-content")
    glowup(
        plan,
        config,
        qualification=LocalQualification(bin_dir="cache/target/cargo/debug"),
        local_content=content,
    )
    runner = RecordingRunner(ROOT)
    with pytest.raises(GateError, match="manifest does not declare"):
        for action in plan.step_named("glowup.content").actions:
            action.perform(Context(runner, config))
    assert not runner.commands


def test_pulled_glowup_does_not_rebuild_source_assets() -> None:
    command = focus.FocusTestCommand(
        RecordingRunner(ROOT),
        _args("install"),
        qualification=BinaryQualification(
            input_dir="pulled",
            package="pulled/capsem.deb",
            bin_dir="pulled/bin",
        ),
    )
    assert not any(label.startswith("assets.build.") for label in command.plan().labels)


def test_focus_adopts_the_owner_lifecycle_without_nesting_a_gate_action() -> None:
    command = focus.FocusTestCommand(
        RecordingRunner(ROOT),
        _args("assets", "clean"),
        qualification=LocalQualification(bin_dir="cache/target/cargo/debug"),
    )

    owner = command._target()
    assert command.exclusive == owner.exclusive
    assert command.private_checkout == owner.private_checkout
    assert command._sandbox_mode == owner._sandbox_mode
    assert "reexec" not in vars(type(command))
    assert re.search(r"(?<![\w-])capsem-gate(?![\w-])", command.plan().describe()) is None


@pytest.mark.parametrize(
    "argv",
    [[variables.FOCUS_TEST, "unknown"], [variables.FOCUS_TEST, "assets", "maybe"]],
)
def test_unknown_focus_names_and_modes_fail_during_parsing(argv: list[str]) -> None:
    with pytest.raises(SystemExit):
        cli.build_parser().parse_args(argv)


def test_the_public_recipe_passes_only_the_group_the_mode_and_slow() -> None:
    """`slow` is the one extra knob: it forwards `--slow`, the permission to
    rebuild host assets whose expensive inputs changed, and nothing else."""
    recipe = (ROOT / "justfile").read_text(encoding="utf-8")
    assert f'{variables.FOCUS_TEST} group mode="reuse" slow="":' in recipe
    assert f"capsem-gate {variables.FOCUS_TEST}" in recipe
    assert '{{ if slow != "" { "--slow" } else { "" } }}' in recipe


def test_the_just_skill_lists_every_focus_owner() -> None:
    guide = (ROOT / "skills/dev-just/SKILL.md").read_text(encoding="utf-8")
    row = next(line for line in guide.splitlines() if "just focus-test <group>" in line)
    for group in focus.TARGETS:
        assert f"`{group}`" in row, f"focus owner {group!r} is missing from /dev-just"


def test_kingslanding_is_a_hermetic_owned_suite_after_fixture_preparation() -> None:
    command = focus.FocusTestCommand(
        RecordingRunner(ROOT),
        _args("kingslanding"),
        qualification=LocalQualification(bin_dir="cache/target/cargo/debug"),
    )
    plan = command.plan()
    prepared = "kingslanding.prefetch"
    labels = {label for label in plan.labels if "pytest.kingslanding" in label}
    assert labels == {"kingslanding.pytest.kingslanding", "kingslanding.pytest.kingslanding-deadlines"}
    for label in labels:
        assert prepared in plan.after_of(label)
        assert "kingslanding.sdk.python.package-prewarm" in plan.after_of(label)
        assert "fast.sdk.typescript.package-prewarm" in plan.after_of(label)
    assert "fast.sdk.python.build" in plan.after_of("kingslanding.sdk.python.package-prewarm")
    assert "fast.sdk.typescript.build" in plan.after_of("fast.sdk.typescript.package-prewarm")
    rendered = plan.describe()
    assert "tests/ironbank/kingslanding" in rendered
    assert "--platform linux/" in rendered
    assert command.private_checkout and command.exclusive


def test_functional_owns_kingslanding_once() -> None:
    command = focus.FocusTestCommand(
        RecordingRunner(ROOT),
        _args("functional"),
        qualification=LocalQualification(bin_dir="cache/target/cargo/debug"),
    )
    plan = command.plan()
    assert {label for label in plan.labels if "pytest.kingslanding" in label} == {
        "functional.pytest.kingslanding",
        "functional.pytest.kingslanding-deadlines",
        "functional.pytest.kingslanding-benchmark",
    }
    assert "--ignore=tests/ironbank/kingslanding" in plan.describe()
