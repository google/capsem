"""Citadel guard: nothing ships before every proof of its lane has passed.

The Citadel is where Capsem records architectural mistakes that must not be
repeated. The fast gate used to stand alone in front of every build, thirty
minutes in which a release did nothing else, because "publishing needs it" was
written as "everything needs it". It now runs beside the builds, which is only
safe while the jobs that write something public name what they depend on.

A publisher is recognised by what GitHub lets it do -- a write permission -- so
a new one is held to this without anybody adding it to a list. What it must
depend on is derived too: every job that is not itself downstream of a
publication.
"""

from __future__ import annotations

import copy
import re
from pathlib import Path

import pytest
from helpers.workflow_contract import workflow_document

WORKFLOWS = Path(__file__).resolve().parents[2] / ".github/workflows"
RATIONALE = __doc__ or ""
LANES = ("release.yaml", "release-assets.yaml")
FAST_GATE = "./.github/workflows/fast-gate.yaml"
PREVIEW = "./.github/actions/release-pairing-preview"

#: Writers that are not part of this lane's publication, each for a reason.
#: `cleanup` deletes the claim of a version that did *not* ship. `resume`
#: continues another run, whose native proofs `client_recovery` verifies.
#: `prerequisites` shows npm its identity and uploads nothing; its permissions
#: and its one command are pinned by test_client_package_publication.py.
ELSEWHERE = {
    "cleanup-unpublished-version-claim",
    "client-publication-prerequisites",
    "resume-client-packages",
}


def _needs(job: dict) -> set[str]:
    needs = job.get("needs", [])
    return {needs} if isinstance(needs, str) else set(needs)


def _upstream(jobs: dict, name: str) -> set[str]:
    seen: set[str] = set()
    frontier = _needs(jobs[name])
    while frontier:
        current = frontier.pop()
        if current not in seen:
            seen.add(current)
            frontier |= _needs(jobs[current])
    return seen


def _writes(job: dict) -> bool:
    permissions = job.get("permissions") or {}
    return permissions == "write-all" or (
        isinstance(permissions, dict) and "write" in permissions.values()
    )


def _runs_after_failure(condition: str) -> bool:
    return bool(re.search(r"always\(\)|failure\(\)|cancelled\(\)", condition))


def _violations(document: dict) -> list[str]:
    jobs = document["jobs"]
    found = []
    if (document.get("permissions") or {}) and _writes(document):
        found.append("the workflow grants every job a write permission")
    publishers = {name for name, job in jobs.items() if _writes(job)} - ELSEWHERE
    first = {name for name in publishers if not _upstream(jobs, name) & publishers}
    proofs = {
        name
        for name in set(jobs) - publishers - ELSEWHERE
        if not _upstream(jobs, name) & publishers
    }
    for name in sorted(first):
        if missing := proofs - _upstream(jobs, name):
            found.append(f"{name} can publish without {sorted(missing)}")
        for gate in (gate for gate, job in jobs.items() if job.get("uses") == FAST_GATE):
            if gate not in _needs(jobs[name]):
                found.append(f"{name} does not name {gate}")
    for name in sorted(publishers):
        condition = str(jobs[name].get("if", ""))
        if _runs_after_failure(condition) and not any(
            f"needs.{need}.result == 'success'" in condition for need in _needs(jobs[name])
        ):
            found.append(f"{name} runs although what it needs failed")
    for name, job in jobs.items():
        deploys = any(step.get("uses") == PREVIEW for step in job.get("steps", []))
        gates = {gate for gate, other in jobs.items() if other.get("uses") == FAST_GATE}
        if deploys and not gates <= _needs(job):
            found.append(f"{name} deploys a preview before the fast gate")
        if job.get("continue-on-error"):
            found.append(f"{name} reports success when it fails")
    return found


@pytest.fixture(params=LANES)
def document(request) -> dict:
    return copy.deepcopy(workflow_document(WORKFLOWS / request.param))


def test_every_publication_waits_for_every_proof(document: dict) -> None:
    assert not _violations(document), RATIONALE


def test_building_does_not_wait_for_the_fast_gate(document: dict) -> None:
    jobs = document["jobs"]
    gate = next(name for name, job in jobs.items() if job.get("uses") == FAST_GATE)
    builds = [name for name in jobs if name.startswith("build-")]
    assert builds
    for name in builds:
        assert gate not in _upstream(jobs, name), f"{name} idles for thirty minutes behind {gate}"


@pytest.mark.parametrize("lane", LANES)
def test_removing_any_proof_from_a_publication_is_caught(lane: str) -> None:
    """The guard is only worth its line in the graph if each edge matters."""
    original = workflow_document(WORKFLOWS / lane)
    jobs = original["jobs"]
    publishers = [name for name, job in jobs.items() if _writes(job) and name not in ELSEWHERE]
    first = [name for name in publishers if not _upstream(jobs, name) & set(publishers)]
    assert first
    for name in first:
        for proof in (need for need in _needs(jobs[name]) if need.startswith(("fast", "test"))):
            broken = copy.deepcopy(original)
            broken["jobs"][name]["needs"] = sorted(_needs(jobs[name]) - {proof})
            assert _violations(broken), f"{name} may drop {proof}"
        ignoring = copy.deepcopy(original)
        ignoring["jobs"][name]["if"] = "${{ always() }}"
        assert _violations(ignoring), f"{name} may ignore a failed proof"


def test_a_new_publisher_and_a_new_proof_are_both_held() -> None:
    original = workflow_document(WORKFLOWS / "release.yaml")
    early = copy.deepcopy(original)
    early["jobs"]["announce"] = {"needs": "source-identity", "permissions": {"contents": "write"}}
    assert any("announce" in line for line in _violations(early))
    unproved = copy.deepcopy(original)
    unproved["jobs"]["test-something-new"] = {"needs": "author-binary-candidate"}
    assert any("test-something-new" in line for line in _violations(unproved))
