"""Citadel guard: a new advisory stops what publishes, and only that.

An advisory published overnight says nothing about the source under test. The
release lanes asked for it inside the fast gate, which the pairing suites and
the client rehearsal also wait for, so one js-yaml notice skipped every proof
the nightly exists to give. The two questions are separate jobs now. That is
safe only while every publisher names the advisory job, and while no lane turns
the audit off in the fast gate without running it beside.
"""

from __future__ import annotations

import copy
from pathlib import Path

import pytest
from citadel.test_release_publication_needs_every_proof import (
    ELSEWHERE,
    FAST_GATE,
    LANES,
    _needs,
    _runs_after_failure,
    _upstream,
    _writes,
)
from helpers.gate import gate_plan
from helpers.workflow_contract import workflow_document

WORKFLOWS = Path(__file__).resolve().parents[2] / ".github/workflows"
RATIONALE = __doc__ or ""
ADVISORIES = "./.github/workflows/dependency-advisories.yaml"
LIVE = {"fast.audit.dependencies", "fast.audit.cargo"}
SCRIPTS = (
    "build_system/scripts/audit/audit-dependencies.py",
    "build_system/scripts/audit/check-cargo-audit.py",
)


def _violations(document: dict) -> list[str]:
    jobs = document["jobs"]
    audits = [name for name, job in jobs.items() if job.get("uses") == ADVISORIES]
    if len(audits) != 1:
        return [f"expected one advisory job, found {audits}"]
    (audit,) = audits
    found = []
    gates = [job for job in jobs.values() if job.get("uses") == FAST_GATE]
    if any(gate.get("with") != jobs[audit].get("with") for gate in gates):
        found.append("the advisory job audits another source than the fast gate")
    publishers = {name for name, job in jobs.items() if _writes(job)} - ELSEWHERE
    for name in sorted(name for name in publishers if not _upstream(jobs, name) & publishers):
        if audit not in _needs(jobs[name]):
            found.append(f"{name} can publish with an open advisory")
        condition = str(jobs[name].get("if", ""))
        if _runs_after_failure(condition) and f"needs.{audit}.result == 'success'" not in condition:
            found.append(f"{name} ignores the advisory job's result")
    found += [
        f"{name} stops at an advisory"
        for name in jobs
        if name.startswith(("test-", "rehearse-", "build-")) and audit in _upstream(jobs, name)
    ]
    return found


@pytest.mark.parametrize("lane", LANES)
def test_an_advisory_stops_publication_and_no_proof(lane: str) -> None:
    assert not _violations(workflow_document(WORKFLOWS / lane)), RATIONALE


@pytest.mark.parametrize("lane", LANES)
@pytest.mark.parametrize("mutation", ["unneeded", "ignored", "gating", "absent", "other-source"])
def test_the_guard_refuses_a_lane_that_loses_the_advisory(lane: str, mutation: str) -> None:
    document = copy.deepcopy(workflow_document(WORKFLOWS / lane))
    jobs = document["jobs"]
    audit = next(name for name, job in jobs.items() if job.get("uses") == ADVISORIES)
    publisher = next(name for name, job in jobs.items() if _writes(job) and audit in _needs(job))
    if mutation == "unneeded":
        jobs[publisher]["needs"] = sorted(_needs(jobs[publisher]) - {audit})
    elif mutation == "ignored":
        jobs[publisher]["if"] = "${{ !cancelled() && needs.fast-gate.result == 'success' }}"
    elif mutation == "gating":
        proof = next(name for name in jobs if name.startswith("test-"))
        jobs[proof]["needs"] = [*_needs(jobs[proof]), audit]
    elif mutation == "absent":
        del jobs[audit]
    else:
        jobs[audit]["with"] = {"source_commit": "main"}
    assert _violations(document), RATIONALE


def test_the_fast_gate_leaves_advisories_out_only_for_a_release_source() -> None:
    steps = workflow_document(WORKFLOWS / "fast-gate.yaml")["jobs"]["static"]["steps"]
    (run,) = (step["run"] for step in steps if "just fast-test" in step.get("run", ""))
    assert run == "just fast-test ${{ inputs.source_commit == '' && 'here' || 'elsewhere' }}", RATIONALE
    callers = {
        path.name: job.get("with", {})
        for path in sorted(WORKFLOWS.glob("*.yaml"))
        for job in workflow_document(path)["jobs"].values()
        if job.get("uses") == FAST_GATE
    }
    assert {name for name, given in callers.items() if given.get("source_commit")} == set(LANES)
    assert "ci.yaml" in callers


def test_the_advisory_job_runs_both_audits_and_nothing_can_excuse_it() -> None:
    document = workflow_document(WORKFLOWS / "dependency-advisories.yaml")
    assert document["permissions"] == {"contents": "read"}
    (job,) = document["jobs"].values()
    assert job["steps"][0]["with"]["ref"] == "${{ inputs.source_commit }}"
    runs = [step.get("run", "") for step in job["steps"]]
    order = [next(index for index, run in enumerate(runs) if script in run) for script in SCRIPTS]
    assert order == sorted(order), "the second database is asked only when the first found nothing"
    assert "continue-on-error" not in str(job)
    assert not any("if" in step for step in job["steps"])


def test_leaving_advisories_elsewhere_drops_them_and_nothing_else() -> None:
    here, default = gate_plan("test-fast", args=(("advisories", "here"),)), gate_plan("test-fast")
    elsewhere = gate_plan("test-fast", args=(("advisories", "elsewhere"),))
    assert set(here.labels) == set(default.labels)
    assert set(here.labels) - set(elsewhere.labels) == LIVE
    assert not set(elsewhere.labels) - set(here.labels)
    assert set(gate_plan("candidate").labels) >= LIVE
