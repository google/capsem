"""Citadel guard: dividing a qualification between runners loses no proof.

The Citadel is where Capsem records architectural mistakes that must not be
repeated. The release lanes ran every VM suite one after another on one runner:
59 minutes, 38 percent of a release, for suites that hand each other nothing.
They now run as a matrix, and a matrix has a failure of its own -- a suite that
no entry names is not a red job, it is an absent one.

So the union of the shards is compared with the undivided plan, step by step
and command by command, and each workflow's matrix with the shards' names.
"""

from __future__ import annotations

from pathlib import Path

import pytest
import yaml
from capsem_builder.gate import config as gate_config
from capsem_builder.gate.errors import GateError
from capsem_builder.gate.qualificationshards import _needed, require_partition, select
from capsem_builder.gate.resume import ancestors
from helpers.gate import gate_plan
from helpers.release_plans import binary_release_plan, runtime_release_plan

ROOT = Path(__file__).resolve().parents[2]
RATIONALE = __doc__ or ""
SHARDS = gate_config.load(ROOT).modules.qualification_shards
CERTIFICATE = "source.verify"

LANES = {
    "release.yaml": ("test-binary-pairing", lambda shard=None: binary_release_plan(shard)[1]),
    "release-assets.yaml": (
        "test-runtime-pairing",
        lambda shard=None: runtime_release_plan(activation_ready="true", shard=shard),
    ),
}


@pytest.fixture(scope="module", params=sorted(LANES))
def lane(request):
    job, plan = LANES[request.param]
    return request.param, job, plan


def _commands(plan) -> dict[str, list[str]]:
    return {step.label: step.render() for step in plan.steps}


def test_the_shards_run_every_step_of_the_undivided_lane(lane) -> None:
    _, _, build = lane
    whole = _commands(build())
    union: dict[str, list[str]] = {}
    for shard in SHARDS:
        part = _commands(build(shard))
        assert part.items() <= whole.items(), f"{shard} runs something the lane does not"
        assert CERTIFICATE in part, f"{shard} never revalidates its source"
        union |= part
    assert union == whole, RATIONALE + f"\nno shard runs {sorted(set(whole) - set(union))}"


def test_each_proof_runs_in_exactly_one_shard(lane) -> None:
    _, _, build = lane
    whole = build()
    for proofs in SHARDS.values():
        for proof in proofs:
            running = [shard for shard in SHARDS if proof in build(shard).labels]
            assert len(running) == 1, f"{proof} runs in {running}"
    # A proof is a step whose result nothing but the certificate consumes.
    terminal = {
        step.label
        for step in whole.steps
        if step.label.startswith(("functional.pytest.", "functional.in", "glowup.pytest."))
    }
    assert terminal <= {proof for proofs in SHARDS.values() for proof in proofs}


def test_a_shard_keeps_the_order_of_the_whole(lane) -> None:
    _, _, build = lane
    whole = build()
    for shard in SHARDS:
        part = build(shard)
        for label in part.labels:
            assert ancestors(part, label) == ancestors(whole, label) & set(part.labels), label
            for before in part.after_of(label) & whole.after_of(label):
                assert part.requires_of(before, label) is whole.requires_of(before, label)


def test_every_shard_that_boots_the_reference_image_stages_it_first(lane) -> None:
    """The installed shard borrowed another shard's image and burned a release.

    The undivided plan staged the image for its VM suites, so every local run
    passed. On its own runner the installed proof found an empty mount.
    """
    _, _, build = lane
    functional = gate_config.load(ROOT).functional
    variable = functional.reference_image.layout_variable
    booted = set()
    for shard in SHARDS:
        part = build(shard)
        commands = _commands(part)
        for label, lines in commands.items():
            if label.startswith("glowup.package") or any(f"{variable}=" in line for line in lines):
                booted.add(shard)
                consumed = _needed(part, (label,)) - {label}
                assert any(
                    "reference_image" in line and "prepare" in line for before in consumed for line in commands[before]
                ), f"{shard}: {label} boots the reference image and nothing it consumes stages it"
    assert "installed" in booted


def test_a_division_that_drops_or_repeats_a_proof_is_refused(lane) -> None:
    _, _, build = lane
    whole = build()
    first, second, *_ = SHARDS
    dropped = {**SHARDS, "measured": SHARDS["measured"][1:]}
    repeated = {**SHARDS, second: (*SHARDS[second], *SHARDS[first])}
    renamed = {**SHARDS, first: ("functional.pytest.retired",)}
    for broken, message in (
        (dropped, "in no shard .*functional.pytest.timing"),
        (repeated, "in several shards .*functional.pytest.broad"),
        (renamed, "not in the plan .*functional.pytest.retired"),
    ):
        with pytest.raises(GateError, match=message):
            require_partition(whole, broken)
        with pytest.raises(GateError, match=message):
            select(whole, broken, "installed")


def test_the_workflow_matrix_is_exactly_the_declared_shards(lane) -> None:
    workflow, job, _ = lane
    document = yaml.safe_load((ROOT / ".github/workflows" / workflow).read_text(encoding="utf-8"))
    strategy = document["jobs"][job]["strategy"]
    assert strategy["matrix"] == {"shard": list(SHARDS)}, RATIONALE
    # One red shard must not cancel the results of the others.
    assert strategy["fail-fast"] is False
    qualify = [step for step in document["jobs"][job]["steps"] if "just qualify-" in step.get("run", "")]
    assert [step["env"]["QUALIFICATION_SHARD"] for step in qualify] == ["${{ matrix.shard }}"]
    assert qualify[0]["run"].rstrip().endswith('"$QUALIFICATION_SHARD"')
    assert "if" not in qualify[0] and "continue-on-error" not in str(document["jobs"][job])


def test_published_benchmarks_come_from_the_shard_that_measures_them(lane) -> None:
    from capsem_builder.docs_metrics.artifacts import SHARD

    workflow, job, _ = lane
    assert {"functional.pytest.benchmark", "functional.pytest.timing"} <= set(SHARDS[SHARD])
    document = yaml.safe_load((ROOT / ".github/workflows" / workflow).read_text(encoding="utf-8"))
    uploads = [step["with"]["name"] for step in document["jobs"][job]["steps"] if "upload-artifact" in step.get("uses", "")]
    assert len(uploads) == 2 and all("-${{ matrix.shard }}-" in name for name in uploads), (
        "two shards uploading one artifact name overwrite or refuse each other"
    )


def test_the_product_suite_runs_alone_as_it_runs_in_the_whole() -> None:
    """What a pull request runs is the part of `test-functional` it names."""
    whole, part = gate_plan("test-functional"), gate_plan("test-functional", args=(("shard", "broad"),))
    suites = {label for label in part.labels if label.startswith("functional.pytest.")}
    assert suites == {"functional.pytest.broad"}
    assert _commands(part).items() <= _commands(whole).items()
    for label in part.labels:
        assert ancestors(part, label) == ancestors(whole, label) & set(part.labels), label
    with pytest.raises(GateError, match="unknown shard"):
        gate_plan("test-functional", args=(("shard", "retired"),))
    with pytest.raises(GateError, match="none of its proofs"):
        gate_plan("test-functional", args=(("shard", "installed"),))
