"""The warm asset shortcut may change work, never the candidate graph."""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import blake3
import pytest
from capsem_builder.cache.config import load_policy
from capsem_builder.gate import (
    assetcondition,
    assetidentity,
    assetrecovery,
    bench,
    guestcommands,
    imagebuild,
    testadmission,
)
from capsem_builder.gate import config as gate_config
from capsem_builder.gate.actions import Action
from capsem_builder.gate.assetcondition import AssetRecovery
from capsem_builder.gate.candidate import CandidateCommand
from capsem_builder.gate.context import Context
from capsem_builder.gate.errors import GateError
from capsem_builder.gate.plan import Plan
from capsem_builder.gate.rebuildpermission import ExpensiveRebuildRefused, RebuildPermission
from helpers.gate import RecordingJournal, RecordingRunner

PROJECT_ROOT = Path(__file__).resolve().parents[3]
CACHE_POLICY = load_policy(PROJECT_ROOT)


class _Probe(Action, name="asset-recovery-probe"):
    def __init__(self, calls: list[str]) -> None:
        self._calls = calls

    def render(self) -> str:
        return "recover host assets"

    def perform(self, context: Context) -> None:
        del context
        self._calls.append("performed")


def _obom_payload(arch: str) -> bytes:
    return json.dumps(
        {
            "bomFormat": "CycloneDX",
            "metadata": {
                "tools": {"components": [{"name": "cdxgen", "version": "12.7.0"}]},
                "component": {
                    "type": "operating-system",
                    "name": f"capsem-rootfs-{arch}",
                    "version": "guest-rootfs",
                    "properties": [
                        {"name": "capsem:evidence:scope", "value": "exported-rootfs"},
                        {"name": "capsem:guest:architecture", "value": arch},
                    ],
                },
            },
            "components": [{"purl": "pkg:deb/debian/base-files@1"}],
        }
    ).encode()


def _seed_assets(config) -> Path:
    tree = config.path(config.imagebuild.output) / config.host_arch().name
    tree.mkdir(parents=True)
    required = (*config.artifacts.bootable, *config.assets.evidence_artifacts)
    entries = {}
    for name in required:
        payload = (
            _obom_payload(config.host_arch().name)
            if name == config.assets.obom_artifact
            else b"qualified"
        )
        (tree / name).write_bytes(payload)
        entries[name] = {
            "hash": blake3.blake3(payload).hexdigest(),
            "sha256": "0" * 64,
            "size": len(payload),
        }
    manifest = config.path(config.imagebuild.output) / config.install.manifest_name
    manifest.write_text(
        json.dumps(
            {
                "format": 2,
                "assets": {
                    "current": "test",
                    "releases": {"test": {"arches": {config.host_arch().name: entries}}},
                },
            }
        ),
        encoding="utf-8",
    )
    return manifest


def _seed_identity_roots(config) -> None:
    """Every declared identity root must exist, so give the temporary checkout one
    file per root; a file root (Cargo.toml) becomes a file, a tree root a tree."""
    for root in config.assets.identity_roots:
        target = config.root / root
        if (PROJECT_ROOT / root).is_file():
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("input", encoding="utf-8")
        else:
            target.mkdir(parents=True, exist_ok=True)
            (target / "input").write_text("input", encoding="utf-8")


def _warm_checkout(tmp_path: Path):
    """Complete assets whose recorded identity matches the checkout."""
    config = gate_config.load(PROJECT_ROOT).model_copy(update={"root": tmp_path})
    _seed_identity_roots(config)
    _seed_assets(config)
    assetcondition.record_identity(config)
    return config


def _recovery_plan(config) -> Plan:
    plan = Plan("asset-recovery")
    assetrecovery.check_assets(plan, config)
    return plan


def test_warm_and_cold_checkouts_describe_the_same_recovery_graph(
    monkeypatch,
) -> None:
    config = gate_config.load(PROJECT_ROOT)
    monkeypatch.setattr(imagebuild, "missing", lambda *_args: [])
    warm_plan = _recovery_plan(config)

    monkeypatch.setattr(imagebuild, "missing", lambda *_args: ["initrd.img"])
    cold_plan = _recovery_plan(config)

    assert warm_plan.labels == cold_plan.labels
    assert warm_plan.edges == cold_plan.edges
    assert "assets.asset-tools" in warm_plan.labels


def test_describing_recovery_never_reads_asset_presence(monkeypatch) -> None:
    config = gate_config.load(PROJECT_ROOT)

    def refuse_plan_time_read(*_args, **_kwargs):
        raise AssertionError("asset presence was read while describing the plan")

    monkeypatch.setattr("capsem_builder.gate.assetcondition.missing", refuse_plan_time_read)

    plan = _recovery_plan(config)

    assert "assets.asset-tools" in plan.labels


def test_recovery_action_skips_warm_assets_and_runs_for_cold_assets(tmp_path: Path) -> None:
    config = _warm_checkout(tmp_path)
    arch = config.host_arch()
    calls: list[str] = []
    recovery = AssetRecovery(config, arch)
    action = recovery.when(_Probe(calls))
    context = Context(
        RecordingRunner(tmp_path),
        config,
        journal=RecordingJournal(),
    )

    action.perform(context)
    assert calls == []

    missing_asset = config.path(config.imagebuild.output) / arch.name / config.artifacts.bootable[0]
    missing_asset.unlink()
    AssetRecovery(config, arch).when(_Probe(calls)).perform(context)

    assert calls == ["performed"]
    assert action.render() == "when host assets are missing or stale: recover host assets"


# ---------------------------------------------------------------------------
# Warm is not the same as current.
#
# The shortcut asked one question -- "are the assets there?" -- and a kernel
# defconfig change therefore never rebuilt the kernel under `focus-test`: the
# run stayed green, booted the old kernel, and the container hook failed with
# "Unknown device type" two runs in a row while the run log recorded nothing
# about the assets at all. Presence is necessary; the identity the lanes
# already compute is what makes reuse honest, and the decision has to be
# written down where the next reader looks.
# ---------------------------------------------------------------------------


def test_warm_assets_are_reused_only_while_their_inputs_are_unchanged(tmp_path: Path) -> None:
    config = _warm_checkout(tmp_path)
    arch = config.host_arch()
    calls: list[str] = []
    runner = RecordingRunner(tmp_path)
    AssetRecovery(config, arch).when(_Probe(calls)).perform(
        Context(runner, config, journal=RecordingJournal())
    )
    assert calls == []
    assert any("current" in note and arch.name in note for note in runner.notes), runner.notes

    _change_kernel_defconfig(config)
    runner = RecordingRunner(tmp_path)
    AssetRecovery(config, arch, RebuildPermission(slow=True)).when(_Probe(calls)).perform(
        Context(runner, config, journal=RecordingJournal())
    )

    assert calls == ["performed"]
    note = "\n".join(runner.notes)
    assert "stale" in note, runner.notes
    assert "config/docker/image/kernel/defconfig.arm64" in note, runner.notes


def _change_kernel_defconfig(config) -> None:
    defconfig = config.root / "config" / "docker" / "image" / "kernel" / "defconfig.arm64"
    defconfig.parent.mkdir(parents=True)
    defconfig.write_text("CONFIG_VETH=y\n", encoding="utf-8")


# ---------------------------------------------------------------------------
# Honouring a changed input is the most expensive thing the gate does: the
# guest Rust builder image, every guest agent, the initrd, the images and the
# host binaries, twenty minutes on a warm machine. It was silently paid for a
# Cargo.lock that moved by accident, twice in one afternoon, while the run
# looked like a slow cache hit. Missing assets are still rebuilt without
# asking -- there is nothing cheaper to do -- but a stale input is a refusal
# that names the input and the flag, so the cost is chosen and batched.
# ---------------------------------------------------------------------------


def test_stale_inputs_are_refused_unless_the_run_said_slow(tmp_path: Path) -> None:
    config = _warm_checkout(tmp_path)
    arch = config.host_arch()
    _change_kernel_defconfig(config)
    calls: list[str] = []
    runner = RecordingRunner(tmp_path)
    context = Context(runner, config, journal=RecordingJournal())

    with pytest.raises(ExpensiveRebuildRefused) as refused:
        AssetRecovery(config, arch).when(_Probe(calls)).perform(context)

    assert calls == [], "the expensive action ran before the refusal"
    message = str(refused.value)
    assert "config/docker/image/kernel/defconfig.arm64" in message
    assert "--slow" in message
    assert any("refusing" in note for note in runner.notes), runner.notes


def test_the_complete_gate_refuses_before_it_admits_the_run(tmp_path: Path, monkeypatch) -> None:
    """The refusal once came from the first asset step, 25 minutes into a run
    that had already counted as the commit's one attempt."""
    config = _warm_checkout(tmp_path)
    _change_kernel_defconfig(config)
    admitted: list[object] = []

    class Working(RecordingRunner):
        observing = False

    monkeypatch.setattr(testadmission, "admit", lambda _command, commit: admitted.append(commit))

    def command(*, slow: bool) -> CandidateCommand:
        subject = CandidateCommand.__new__(CandidateCommand)
        subject._config = config
        subject._runner = Working(tmp_path)
        subject._args = argparse.Namespace(slow=slow)
        return subject

    with pytest.raises(GateError, match=r"defconfig\.arm64"):
        command(slow=False).admit(None)
    assert admitted == []
    command(slow=True).admit(None)
    assert admitted == [None]


def test_source_only_changes_rebuild_without_slow(tmp_path: Path) -> None:
    """A core edit must rebuild to be tested; refusing it would teach --slow
    as a reflex and stop it protecting the lock files."""
    config = _warm_checkout(tmp_path)
    arch = config.host_arch()
    source = config.root / "crates" / "capsem-core" / "src" / "lib.rs"
    source.parent.mkdir(parents=True, exist_ok=True)
    source.write_text("pub fn changed() {}\n", encoding="utf-8")
    calls: list[str] = []
    runner = RecordingRunner(tmp_path)

    AssetRecovery(config, arch).when(_Probe(calls)).perform(
        Context(runner, config, journal=RecordingJournal())
    )

    assert calls == ["performed"]
    note = "\n".join(runner.notes)
    assert "crates/capsem-core/src/lib.rs" in note, runner.notes
    assert "refusing" not in note, runner.notes


def test_expensive_inputs_are_a_subset_of_the_identity_roots() -> None:
    """The refusal names inputs the identity digests; a path outside the roots
    would never be seen as changed and the guard would be silently empty."""
    from capsem_builder.gate.assetschema import AssetsConfig

    config = gate_config.load(PROJECT_ROOT)
    assert config.assets.expensive_inputs, "the guard has nothing to refuse"
    for path in config.assets.expensive_inputs:
        assert config.assets.is_expensive(path)
    assert not config.assets.is_expensive("crates/capsem-core/src/lib.rs")
    with pytest.raises(ValueError, match="outside"):
        AssetsConfig.model_validate(
            config.assets.model_dump() | {"expensive_inputs": ("web/app/package.json",)}
        )


def test_missing_assets_are_rebuilt_without_slow(tmp_path: Path) -> None:
    config = _warm_checkout(tmp_path)
    arch = config.host_arch()
    (config.path(config.imagebuild.output) / arch.name / config.artifacts.bootable[0]).unlink()
    calls: list[str] = []
    context = Context(RecordingRunner(tmp_path), config, journal=RecordingJournal())

    AssetRecovery(config, arch).when(_Probe(calls)).perform(context)

    assert calls == ["performed"]


def test_a_refused_cohort_refuses_every_action_before_any_runs(tmp_path: Path) -> None:
    """The decision is shared: the first conditional step raises, and a later
    step in the same cohort raises the same way rather than proceeding as if
    the first had rebuilt."""
    config = _warm_checkout(tmp_path)
    _change_kernel_defconfig(config)
    recovery = AssetRecovery(config, config.host_arch())
    calls: list[str] = []
    context = Context(RecordingRunner(tmp_path), config, journal=RecordingJournal())

    for _ in range(2):
        with pytest.raises(ExpensiveRebuildRefused):
            recovery.when(_Probe(calls)).perform(context)
    assert calls == []


def test_every_gate_command_that_recovers_assets_accepts_slow() -> None:
    """The refusal names a flag; every command whose plan can reach the
    recovery must parse it, or the message sends the reader to an error."""
    from capsem_builder.gate.cli import build_parser

    parser = build_parser()
    for argv in (
        ["candidate"],
        ["test-candidate"],
        ["focus-test", "kingslanding"],
        [bench.BenchCommand.name],
        ["check-assets"],
        ["test-kingslanding"],
    ):
        args = parser.parse_args([*argv, "--slow"])
        assert RebuildPermission.from_args(args).slow, argv
        assert not RebuildPermission.from_args(parser.parse_args(argv)).slow, argv


@pytest.mark.parametrize("command_type", [guestcommands.ShellCommand, guestcommands.ExecCommand])
def test_guest_command_slow_reaches_asset_recovery(tmp_path: Path, monkeypatch, command_type) -> None:
    config = _warm_checkout(tmp_path)
    _change_kernel_defconfig(config)
    # This case tests the recovery decision; initrd packaging needs unrelated
    # version files that the small identity fixture deliberately omits.
    monkeypatch.setattr("capsem_builder.gate.imagebases.required_rust_builder_names", lambda *_args: ())
    monkeypatch.setattr("capsem_builder.gate.initrd.pack", lambda _plan, _config, *, after: after[-1])
    command = command_type(
        RecordingRunner(PROJECT_ROOT),
        argparse.Namespace(slow=True, guest_command="true", sandbox=None),
    )
    command._config = config
    conditional = next(
        action
        for step in command.plan().steps
        for action in step.actions
        if action.name == "when-host-assets-stale"
    )
    assert conditional._recovery.decision().refusal is None


def test_warm_assets_without_an_identity_record_are_rebuilt(tmp_path: Path) -> None:
    """Assets built before identities were recorded cannot prove they are
    current; one rebuild buys the record."""
    config = gate_config.load(PROJECT_ROOT).model_copy(update={"root": tmp_path})
    _seed_identity_roots(config)
    _seed_assets(config)
    calls: list[str] = []
    runner = RecordingRunner(tmp_path)

    AssetRecovery(config, config.host_arch()).when(_Probe(calls)).perform(
        Context(runner, config, journal=RecordingJournal())
    )

    assert calls == ["performed"]
    assert any("no identity record" in note for note in runner.notes), runner.notes


def test_the_decision_and_its_reason_are_noted_once_per_cohort(tmp_path: Path) -> None:
    config = _warm_checkout(tmp_path)
    recovery = AssetRecovery(config, config.host_arch())
    calls: list[str] = []
    runner = RecordingRunner(tmp_path)
    context = Context(runner, config, journal=RecordingJournal())

    recovery.when(_Probe(calls)).perform(context)
    recovery.when(_Probe(calls)).perform(context)

    assert calls == []
    assert len([note for note in runner.notes if "host assets" in note]) == 1, runner.notes


def test_a_completed_build_records_the_identity_it_was_built_from(tmp_path: Path) -> None:
    config = gate_config.load(PROJECT_ROOT).model_copy(update={"root": tmp_path})
    _seed_identity_roots(config)
    _seed_assets(config)
    recovery = AssetRecovery(config, config.host_arch())
    runner = RecordingRunner(tmp_path)

    recovery.when(recovery.record()).perform(Context(runner, config, journal=RecordingJournal()))

    record = json.loads(
        (config.path(config.imagebuild.output) / config.assets.host_identity_record).read_text(
            encoding="utf-8"
        )
    )
    assert record["identity"] == assetidentity.lane_identity(config)
    assert "guest/input" in record["inputs"]
    # The record is authority for the next run: nothing to rebuild now.
    calls: list[str] = []
    AssetRecovery(config, config.host_arch()).when(_Probe(calls)).perform(
        Context(RecordingRunner(tmp_path), config, journal=RecordingJournal())
    )
    assert calls == []


def test_the_identity_is_recorded_after_the_last_image_build(monkeypatch) -> None:
    config = gate_config.load(PROJECT_ROOT)
    plan = _recovery_plan(config)
    recorded = plan.step_named("assets.record-identity")
    (action,) = recorded.actions
    assert action.name == "when-host-assets-stale"
    assert action.render() == "when host assets are missing or stale: record host asset identity"
    last_image = f"assets.image.all.{config.host_arch().name}"
    assert (last_image, recorded.label) in plan.edges


def test_nonempty_partial_asset_output_cannot_satisfy_recovery(tmp_path: Path) -> None:
    base = gate_config.load(PROJECT_ROOT)
    config = base.model_copy(update={"root": tmp_path})
    arch = config.host_arch()
    tree = config.path(config.imagebuild.output) / arch.name
    tree.mkdir(parents=True)
    for name in (*config.artifacts.bootable, *config.assets.evidence_artifacts):
        (tree / name).write_bytes(b"partial producer output")
    calls: list[str] = []
    context = Context(RecordingRunner(tmp_path), config, journal=RecordingJournal())

    AssetRecovery(config, arch).when(_Probe(calls)).perform(context)

    assert calls == ["performed"]


def test_manifest_digest_must_match_every_boot_and_evidence_artifact(tmp_path: Path) -> None:
    base = gate_config.load(PROJECT_ROOT)
    config = base.model_copy(update={"root": tmp_path})
    arch = config.host_arch()
    _seed_assets(config)
    changed = config.path(config.imagebuild.output) / arch.name / config.assets.obom_artifact
    changed.write_bytes(b"nonempty but not the completed producer output")
    calls: list[str] = []
    context = Context(RecordingRunner(tmp_path), config, journal=RecordingJournal())

    AssetRecovery(config, arch).when(_Probe(calls)).perform(context)

    assert calls == ["performed"]


def test_rehashed_raw_scanner_output_is_not_a_completed_asset_build(tmp_path: Path) -> None:
    base = gate_config.load(PROJECT_ROOT)
    config = base.model_copy(update={"root": tmp_path})
    arch = config.host_arch()
    manifest = _seed_assets(config)
    obom = config.path(config.imagebuild.output) / arch.name / config.assets.obom_artifact
    raw = json.dumps(
        {
            "bomFormat": "CycloneDX",
            "metadata": {
                "timestamp": "2026-08-12T00:00:00Z",
                "tools": {"components": [{"name": "cdxgen", "version": "12.7.0"}]},
                "component": {"type": "container", "name": "rootfs"},
            },
            "components": [{"purl": "pkg:deb/debian/base-files@1"}],
        }
    ).encode()
    obom.write_bytes(raw)
    document = json.loads(manifest.read_text(encoding="utf-8"))
    entry = document["assets"]["releases"]["test"]["arches"][arch.name][obom.name]
    entry["hash"] = blake3.blake3(raw).hexdigest()
    entry["size"] = len(raw)
    manifest.write_text(json.dumps(document), encoding="utf-8")
    calls: list[str] = []
    context = Context(RecordingRunner(tmp_path), config, journal=RecordingJournal())

    AssetRecovery(config, arch).when(_Probe(calls)).perform(context)

    assert calls == ["performed"]


def test_one_cold_decision_covers_every_action_in_the_recovery(tmp_path: Path) -> None:
    base = gate_config.load(PROJECT_ROOT)
    config = base.model_copy(update={"root": tmp_path})
    recovery = AssetRecovery(config, config.host_arch())
    calls: list[str] = []
    context = Context(RecordingRunner(tmp_path), config, journal=RecordingJournal())

    recovery.when(_Probe(calls)).perform(context)
    _seed_assets(config)
    recovery.when(_Probe(calls)).perform(context)

    assert calls == ["performed", "performed"]


def test_the_one_recovery_build_invalidates_completion_first() -> None:
    """There is one runtime, so recovery is one build -- and it removes the
    manifest before building, so an interrupted build cannot leave a tree
    that still reads as complete."""
    config = gate_config.load(PROJECT_ROOT)

    plan = Plan("asset-recovery-order")
    (image,) = assetrecovery.check_assets(plan, config)

    assert image.label == f"assets.image.all.{config.host_arch().name}"
    manifest = config.path(config.imagebuild.output) / config.install.manifest_name
    assert image.actions[0].render() == f"when host assets are missing or stale: rm -rf {manifest}"
    assert "capsem-admin" in image.actions[1].render()


# ---------------------------------------------------------------------------
# What the shortcut may skip.
#
# The recovery fragment is conditioned on "this host's assets are missing",
# which is right for building assets and wrong for building the *tool* that
# builds them. `assets.guest-builders` materialises the locked guest Rust
# builder image, and `initrd.guest-agents` -- which is not conditioned on
# anything -- runs `capsem-builder agent` and needs that image.
#
# So on a machine with warm assets and a stale builder, the gate skipped
# materialising the builder and then failed four steps later with
#
#     locked guest Rust builder is missing: capsem-guest-rust-x86_64:97972c5e...
#
# The builder goes stale on its own schedule: it is keyed on `Cargo.lock`, so
# adding one dependency invalidates it while every asset on disk stays valid.
# That is precisely the case the condition cannot see.
# ---------------------------------------------------------------------------


def _candidate_steps() -> dict:
    from capsem_builder.gate import candidateplan
    from capsem_builder.gate.qualification import LocalQualification

    config = gate_config.load(PROJECT_ROOT)
    plan = Plan("candidate")
    candidateplan.compose(
        plan,
        config,
        qualification=LocalQualification(bin_dir=config.modules.default_bin_dir),
    )
    return {step.label: step for step in plan.steps}


def _is_conditional(step) -> bool:
    return any(action.name == "when-host-assets-stale" for action in step.actions)


def test_the_guest_rust_builder_is_materialised_whatever_the_assets_look_like() -> None:
    """A later step needs it, and that step asks no questions.

    Making it unconditional costs nothing on a warm machine:
    `materialize_rust_builders` checks `image_exists` and notes that the image
    is already present. What it buys is that "my assets are warm" stops
    meaning "my toolchain is current".
    """
    steps = _candidate_steps()
    builders = steps.get("assets.guest-builders")
    assert builders is not None, sorted(steps)
    assert not _is_conditional(builders), (
        "the guest Rust builder is built only when host assets are missing, "
        "but `initrd.guest-agents` needs it unconditionally -- so a warm "
        "checkout with a stale builder fails four steps later"
    )


def test_the_step_that_needs_the_builder_still_asks_no_questions() -> None:
    """If this ever becomes conditional, the guard above stops being needed.

    Pinning it means the two cannot quietly diverge again in the other
    direction.
    """
    steps = _candidate_steps()
    agents = steps.get("initrd.guest-agents")
    assert agents is not None, sorted(steps)
    assert not _is_conditional(agents)


def test_building_assets_is_still_skipped_on_a_warm_checkout() -> None:
    """The shortcut is the point; only the tool leaves it."""
    steps = _candidate_steps()
    arch = gate_config.load(PROJECT_ROOT).host_arch().name
    for label in (f"assets.image.all.{arch}", "assets.recovery-dependencies"):
        subject = steps.get(label)
        assert subject is not None, sorted(steps)
        assert _is_conditional(subject), f"{label} lost the warm-asset shortcut"


# ---------------------------------------------------------------------------
# Rebuilding assets nothing changed.
#
# `AssetLanes._build` shells into `capsem-admin image build` for every
# architecture and every stage, every run, with no check of any kind. Four consecutive
# qualifications of one release spent about 25 minutes each rebuilding both
# architectures' assets from sources none of them had touched -- the last
# three changed only test files and a shell function.
#
# The build cache used to carry only `assets/`, which this lane does not read;
# `_when_stale` recovery answers a different question. The lane's own
# `cache/target/tests/ironbank` tree now travels between prefixes with a receipt, and
# preflight must preserve those isolated roots long enough to validate them.
# ---------------------------------------------------------------------------


def test_the_lane_identity_covers_everything_an_asset_is_built_from() -> None:
    """Over-hashing costs a rebuild; under-hashing ships a stale asset.

    So the list is declared, reviewable, and deliberately wider than it
    strictly needs to be. A path that can change what lands in a VM and is
    absent here is the bug this guard exists to catch.
    """
    from capsem_builder.gate import assetidentity

    covered = set(assetidentity.roots(gate_config.load(PROJECT_ROOT)))
    for required in (
        "guest",  # guest scripts and files the images contain
        "config",  # packages, VM values, and templates
        "build_system/builder/image",  # the image build implementation
        "crates/capsem-admin",  # the public image build rail
        "crates/capsem-core",  # config semantics used by admin
        "crates/capsem-logger",  # capsem-core's local dependency closure
        "crates/capsem-agent",  # the guest agent binary
        "crates/capsem-proto",  # the agent/core shared protocol
        "crates/capsem-bench",  # the guest benchmark binary in rootfs
        "Cargo.toml",  # workspace versions and dependency features
        "Cargo.lock",  # exact Rust dependency graph
        "build_system/pyproject.toml",  # Python builder dependency declaration
        "build_system/uv.lock",  # exact Python dependency graph
        ".cargo/config.toml",  # cross-target compiler/linker configuration
        "rust-toolchain.toml",  # exact Rust compiler and components
    ):
        assert any(root == required or root.startswith(f"{required}/") for root in covered), (
            f"{required} can change what a VM boots and is not part of the lane "
            f"identity, so a change there would reuse a stale asset: {sorted(covered)}"
        )


def test_a_lane_whose_inputs_are_unchanged_is_reused(tmp_path: Path) -> None:
    from capsem_builder.gate import assetidentity

    (tmp_path / "guest").mkdir()
    (tmp_path / "guest" / "init").write_text("one", encoding="utf-8")
    first = assetidentity.digest_of(tmp_path, ("guest",))
    assert assetidentity.digest_of(tmp_path, ("guest",)) == first


def test_a_lane_whose_inputs_moved_is_rebuilt(tmp_path: Path) -> None:
    from capsem_builder.gate import assetidentity

    (tmp_path / "guest").mkdir()
    (tmp_path / "guest" / "init").write_text("one", encoding="utf-8")
    first = assetidentity.digest_of(tmp_path, ("guest",))
    (tmp_path / "guest" / "init").write_text("two", encoding="utf-8")
    assert assetidentity.digest_of(tmp_path, ("guest",)) != first


def test_a_new_file_changes_the_identity(tmp_path: Path) -> None:
    """Addition is a change. Hashing contents alone would miss it."""
    from capsem_builder.gate import assetidentity

    (tmp_path / "guest").mkdir()
    (tmp_path / "guest" / "init").write_text("one", encoding="utf-8")
    first = assetidentity.digest_of(tmp_path, ("guest",))
    (tmp_path / "guest" / "extra").write_text("", encoding="utf-8")
    assert assetidentity.digest_of(tmp_path, ("guest",)) != first


def test_an_executable_mode_change_changes_the_identity(tmp_path: Path) -> None:
    """Docker COPY preserves mode, so equal bytes can still build new output."""
    from capsem_builder.gate import assetidentity

    script = tmp_path / "guest" / "build.sh"
    script.parent.mkdir()
    script.write_text("#!/bin/sh\n", encoding="utf-8")
    script.chmod(0o644)
    first = assetidentity.digest_of(tmp_path, ("guest",))

    script.chmod(0o755)

    assert assetidentity.digest_of(tmp_path, ("guest",)) != first


def test_a_symlink_target_change_changes_the_identity(tmp_path: Path) -> None:
    """The path a build context exposes is an input even when bytes match."""
    from capsem_builder.gate import assetidentity

    guest = tmp_path / "guest"
    guest.mkdir()
    (guest / "one").write_text("same", encoding="utf-8")
    (guest / "two").write_text("same", encoding="utf-8")
    selected = guest / "selected"
    selected.symlink_to("one")
    first = assetidentity.digest_of(tmp_path, ("guest",))

    selected.unlink()
    selected.symlink_to("two")

    assert assetidentity.digest_of(tmp_path, ("guest",)) != first


def test_an_absent_root_is_refused_rather_than_hashed_as_empty(tmp_path: Path) -> None:
    """A typo in the declared list would otherwise read as "nothing here",
    silently shrinking the identity to the roots that happen to exist."""
    from capsem_builder.gate import assetidentity
    from capsem_builder.gate.errors import GateError

    with pytest.raises(GateError, match="ghost"):
        assetidentity.digest_of(tmp_path, ("ghost",))


def _seed_lane_receipt(tmp_path: Path, *, identity: str = "a" * 64):
    from capsem_builder.gate import assetreceipt

    base = gate_config.load(PROJECT_ROOT)
    (tmp_path / "config").mkdir(parents=True, exist_ok=True)
    (tmp_path / "config" / "cache.toml").write_bytes(
        (PROJECT_ROOT / "config" / "cache.toml").read_bytes()
    )
    prefix = base.prefix.model_copy(
        update={
            "parent": str(tmp_path / "prefixes"),
            "build_cache": str(tmp_path / "cache" / "target" / "prefix-products"),
            "cargo_target": str(tmp_path / "cache" / "target" / "cargo"),
        }
    )
    config = base.model_copy(update={"root": tmp_path, "prefix": prefix})
    arch = config.arch("x86_64")
    output = config.path(config.assets.test_root) / f"build-{arch.name}"
    produced = output / arch.name
    produced.mkdir(parents=True)
    for name in (*config.artifacts.bootable, *config.assets.evidence_artifacts):
        payload = _obom_payload(arch.name) if name == config.assets.obom_artifact else b"bytes"
        (produced / name).write_bytes(payload)
    assetreceipt.record(
        config,
        output,
        identity,
        arch=arch,
        stage="packed",
    )
    return config, arch, output, produced


def test_the_lane_skips_a_build_only_when_its_receipt_and_bytes_match(tmp_path: Path) -> None:
    """The whole point: unchanged inputs cost nothing.

    Recorded beside the output rather than in a side table, so a reused tree
    and the identity that justifies reusing it cannot be separated -- a stamp
    that outlives its assets is how a cache starts lying.
    """
    from capsem_builder.gate import assetreceipt

    config, arch, output, _produced = _seed_lane_receipt(tmp_path)

    assert assetreceipt.validates(config, output, "a" * 64, arch=arch)
    assert not assetreceipt.validates(config, output, "b" * 64, arch=arch)
    # A receipt names the architecture it was built for; the other one's
    # lane cannot borrow it.
    assert not assetreceipt.validates(config, output, "a" * 64, arch=config.arch("arm64"))


@pytest.mark.parametrize("mutation", ["change", "delete", "add"])
def test_a_receipt_never_accepts_mutated_or_partial_output(tmp_path: Path, mutation: str) -> None:
    """Existence plus a matching input stamp is not reusable authority."""
    from capsem_builder.gate import assetreceipt

    config, arch, output, produced = _seed_lane_receipt(tmp_path)
    target = produced / config.artifacts.rootfs
    if mutation == "change":
        target.write_bytes(b"different")
    elif mutation == "delete":
        target.unlink()
    else:
        (produced / "unrecorded").write_bytes(b"extra")

    assert not assetreceipt.validates(config, output, "a" * 64, arch=arch)


def test_preflight_keeps_only_reusable_lane_roots(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The cache is not real if preflight deletes it before the hit check."""
    from capsem_builder.gate import assetlanes

    config, arch, output, _produced = _seed_lane_receipt(tmp_path)
    # A complete gate exports the outer checkout for its private prefix. This
    # unit owns a temporary repository and must not inherit that cache owner,
    # or its fixture in /tmp is incorrectly paired with the live cache.
    monkeypatch.delenv(CACHE_POLICY.authority_environment, raising=False)
    test_root = output.parent
    (test_root / config.assets.merged_assets_dir).mkdir()
    # Anything that is not a lane root is obsolete output.
    obsolete = test_root / "retired"
    obsolete.mkdir()
    log = config.path(config.assets.test_root) / f"build-{arch.name}.log"
    log.write_text("old", encoding="utf-8")
    monkeypatch.setattr("capsem_builder.gate.assetidentity.lane_identity", lambda _config: "a" * 64)

    assetlanes.prepare_workspace(config)

    assert output.is_dir()
    assert not (test_root / config.assets.merged_assets_dir).exists()
    assert not obsolete.exists()
    assert not log.exists()


def test_asset_plan_seals_receipts_before_packing_can_be_carried() -> None:
    """A journal may call packing complete only after its exact receipt exists."""
    from capsem_builder.gate.assetplan import fragment

    config = gate_config.load(PROJECT_ROOT)
    plan = Plan("asset-receipts")
    fragment(plan, config)

    for arch in config.architectures:
        lane = plan.step_named(f"assets.build.{arch}")
        assert [check.name for check in lane.carry_checks] == ["require-asset-lane-receipts"]
    packed = plan.step_named("assets.pack-initrds")
    assert packed.actions[-1].name == "seal-packed-asset-lane-receipts"
    assert [check.name for check in packed.carry_checks] == ["require-asset-lane-receipts"]
