"""Citadel guard: one failed proof may not hide the result of another.

The Citadel is where Capsem records architectural mistakes that must not be
repeated. Eleven of seventeen 0.7 binary release runs died in the pairing
gate, 80 to 145 minutes in. Its suites were chained by the same edges that
carry build output, so one slow-runner timeout in the first suite skipped the
fourteen steps behind it. Each run reported about one problem, and each problem
cost a new commit and a new run.

Suites that share a machine still run one after another. That is an `ORDER`
edge (`waits_for`), and it does not stop the later step. What a proof needs is
declared separately, and what ends a run -- a publication, or the step that
certifies the source -- is stopped by any failure upstream.
"""

from __future__ import annotations

import pytest
from capsem_builder.gate.execution import Kind
from capsem_builder.gate.planchecks import blockers
from helpers.gate import PROJECT_ROOT, built_command, gate_plan
from helpers.release_plans import binary_release_plan, runtime_release_plan

RATIONALE = __doc__ or ""

PLANS = {
    "qualify-binaries": lambda: binary_release_plan()[1],
    "qualify-assets": lambda: runtime_release_plan(activation_ready="true"),
    "candidate": lambda: gate_plan("candidate"),
}

#: The independent verdicts of each plan, by what they are rather than where.
SUITES = ("functional.pytest.", "functional.injection", "functional.integration")
PULLED = ("glowup.pytest.managed-restart", "glowup.platform-support", "glowup.package")


def _stopped_by(plan, broken: str) -> set[str]:
    """Everything the scheduler would skip if exactly this step failed."""
    stopped = {broken}
    for wave in plan.order():
        stopped |= {step.label for step in wave if blockers(plan, step.label) & stopped}
    return stopped - {broken}


@pytest.fixture(scope="module", params=sorted(PLANS))
def named_plan(request):
    return request.param, PLANS[request.param]()


def test_a_red_suite_stops_no_other_suite(named_plan) -> None:
    name, plan = named_plan
    suites = [label for label in plan.labels if label.startswith(SUITES)]
    assert len(suites) >= 9, f"{name} lost its suites: {suites}"
    for suite in suites:
        assert not _stopped_by(plan, suite) & set(suites), RATIONALE + f"\n{name}: {suite}"


@pytest.mark.parametrize("name", ["qualify-binaries", "qualify-assets"])
def test_a_red_suite_still_says_whether_the_package_installs(name: str) -> None:
    plan = PLANS[name]()
    proofs = [label for label in plan.labels if label.startswith((*SUITES, *PULLED))]
    assert len(proofs) >= 12, proofs
    for proof in proofs:
        assert _stopped_by(plan, proof) == {"source.verify"}, RATIONALE + f"\n{name}: {proof}"


def test_a_missing_input_still_stops_what_needs_it() -> None:
    plan = PLANS["qualify-binaries"]()
    stopped = _stopped_by(plan, "artifacts.release-inputs.verify")
    assert {"functional.pytest.broad", "functional.pytest.timing", *PULLED} <= stopped
    assert "functional.pytest.broad" in _stopped_by(plan, "functional.native-file-content.compile")


def test_only_the_broad_suite_reads_what_was_compiled_for_it() -> None:
    """The other suites do not name these artifacts as inputs, so none may read one."""
    readers = {
        path.relative_to(PROJECT_ROOT).as_posix()
        for path in (PROJECT_ROOT / "tests").rglob("*.py")
        if "citadel" not in path.parts
        and any(
            name in path.read_text(encoding="utf-8")
            for name in ("functional.native_file_content", "logger_rehydration")
        )
    }
    assert readers == {
        "tests/ironbank/test_db_rehydrate.py",
        "tests/ironbank/test_security_approval_guest_file_content.py",
    }


@pytest.mark.parametrize("command", ["candidate", "qualify-binaries", "qualify-assets"])
def test_the_source_certificate_needs_every_proof(command: str) -> None:
    plan = PLANS[command]()
    # Bookkeeping for the next run's cache; it says nothing about this source.
    everything = set(plan.labels) - {"source.verify", "assets.record-identity"}
    unproved = {label for label in everything if "source.verify" not in _stopped_by(plan, label)}
    assert not unproved, f"{command} certifies a run in which these failed: {sorted(unproved)}"


@pytest.mark.parametrize("command", ["release-binaries", "release-assets"])
def test_a_publication_needs_everything_before_it(command: str) -> None:
    plan = built_command(PROJECT_ROOT, command, (("channel", "stable"),))._describe()
    published = [step.label for step in plan.steps if step.kind is Kind.PUBLISH]
    assert published
    for label in published:
        order = [step.label for wave in plan.order() for step in wave]
        for earlier in order[: order.index(label)]:
            assert label in _stopped_by(plan, earlier), f"{label} ships although {earlier} failed"


def test_a_coverage_floor_to_raise_hides_no_other_result() -> None:
    """Moving a floor is clerical. It cost whole runs their VM results (#315)."""
    plan = PLANS["candidate"]()
    floors = "static.rust-coverage-floors"
    assert floors in plan.labels
    assert _stopped_by(plan, floors) == {"source.verify"}, RATIONALE
    # A failed test is not clerical.
    assert "functional.pytest.broad" in _stopped_by(plan, "static.rust-coverage")


ADVISORIES = ("fast.audit.dependencies", "fast.audit.cargo")


def test_a_new_dependency_advisory_hides_no_other_result() -> None:
    """An advisory published overnight says nothing about the source under test.

    The nightly of 2026-12-31 stopped at a js-yaml advisory in the
    documentation tooling before one product test ran. It still fails the run
    and stops the certificate, so nothing is released with it.
    """
    plan = PLANS["candidate"]()
    osv, rustsec = ADVISORIES
    # The second database is asked only when the first found nothing.
    assert _stopped_by(plan, osv) == {rustsec, "source.verify"}, RATIONALE
    assert _stopped_by(plan, rustsec) == {"source.verify"}, RATIONALE
    # A file that does not parse is not an advisory.
    assert "functional.pytest.broad" in _stopped_by(plan, "fast.audit.source-syntax")
