from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
from capsem_builder.release.tools import verify_release_recovery_run as VERIFY
from helpers.workflow_contract import workflow_jobs

PROJECT_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = PROJECT_ROOT / ".github/workflows"

SOURCE = "a" * 40
RUN_ID = "42"


def _run(failed_job: str = VERIFY.DEPLOY_JOB) -> dict[str, Any]:
    outcomes = {
        VERIFY.ASSEMBLY_JOB: "success",
        VERIFY.CANDIDATE_JOB: "success",
        VERIFY.DEPLOY_JOB: "failure",
        VERIFY.POST_DEPLOY_JOB: "skipped",
    }
    if failed_job == VERIFY.ASSEMBLY_JOB:
        outcomes = {
            VERIFY.ASSEMBLY_JOB: "failure",
            VERIFY.CANDIDATE_JOB: "skipped",
            VERIFY.SKIPPED_DEPLOY_JOB: "skipped",
            VERIFY.POST_DEPLOY_JOB: "skipped",
        }
    return {
        "databaseId": 42,
        "headSha": SOURCE,
        "headBranch": f"capsem-source-{SOURCE}",
        "event": "workflow_dispatch",
        "workflowName": "Release",
        "status": "completed",
        "conclusion": "failure",
        "jobs": [
            *({"name": name, "conclusion": "success"} for name in VERIFY.QUALIFIED_JOBS),
            *({"name": name, "conclusion": conclusion} for name, conclusion in outcomes.items()),
        ],
    }


def test_recovery_accepts_only_a_verified_candidate_stopped_at_deployment() -> None:
    VERIFY.verify_recovery_run(_run(), RUN_ID, SOURCE)


def test_recovery_accepts_qualified_release_stopped_at_channel_assembly() -> None:
    VERIFY.verify_recovery_run(
        _run(VERIFY.ASSEMBLY_JOB),
        RUN_ID,
        SOURCE,
        failed_job=VERIFY.ASSEMBLY_JOB,
    )


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("headSha", "b" * 40),
        ("headBranch", "main"),
        ("event", "push"),
        ("workflowName", "CI"),
        ("status", "in_progress"),
        ("conclusion", "success"),
    ],
)
def test_recovery_rejects_wrong_run_identity(field: str, value: str) -> None:
    run = _run()
    run[field] = value
    with pytest.raises(ValueError, match="identity mismatch"):
        VERIFY.verify_recovery_run(run, RUN_ID, SOURCE)


@pytest.mark.parametrize(
    ("job", "conclusion"),
    [
        (VERIFY.CANDIDATE_JOB, "failure"),
        (VERIFY.DEPLOY_JOB, "success"),
        (VERIFY.POST_DEPLOY_JOB, "success"),
        ("Binary pairing gate (machine)", "failure"),
    ],
)
def test_recovery_rejects_any_other_job_outcome(job: str, conclusion: str) -> None:
    run = _run()
    for row in run["jobs"]:
        if row["name"] == job:
            row["conclusion"] = conclusion
    with pytest.raises(ValueError, match="did not stop only at deployment"):
        VERIFY.verify_recovery_run(run, RUN_ID, SOURCE)


def test_assembly_recovery_rejects_any_unqualified_artifact() -> None:
    run = _run(VERIFY.ASSEMBLY_JOB)
    next(row for row in run["jobs"] if row["name"] == "build-app-macos")["conclusion"] = "failure"
    with pytest.raises(ValueError, match="did not stop only at assemble-release-channel"):
        VERIFY.verify_recovery_run(
            run,
            RUN_ID,
            SOURCE,
            failed_job=VERIFY.ASSEMBLY_JOB,
        )


def test_recovery_rejects_duplicate_jobs() -> None:
    run = _run()
    run["jobs"].append({"name": VERIFY.CANDIDATE_JOB, "conclusion": "success"})
    with pytest.raises(ValueError, match="duplicate job"):
        VERIFY.verify_recovery_run(run, RUN_ID, SOURCE)


def _expanded(title: str, row: dict[str, str]) -> str:
    for axis, value in row.items():
        title = title.replace("${{ matrix." + axis + " }}", value)
    return title


def _reported_names(workflow: str = "release.yaml") -> dict[str, list[str]]:
    """Each job's names as GitHub reports them, called workflows and matrices expanded."""
    names: dict[str, list[str]] = {}
    for identity, job in workflow_jobs(WORKFLOWS / workflow).items():
        if called := job.get("uses"):
            inner = _reported_names(Path(called).name)
            names[identity] = [f"{identity} / {name}" for group in inner.values() for name in group]
            continue
        title = job.get("name", identity)
        matrix = (job.get("strategy") or {}).get("matrix") or {}
        rows = matrix.get("include") or [
            {axis: value} for axis, values in matrix.items() for value in values
        ]
        if not rows:
            names[identity] = [title]
        elif "matrix." in title:
            names[identity] = [_expanded(title, row) for row in rows]
        else:
            names[identity] = [f"{title} ({', '.join(row.values())})" for row in rows]
    return names


def test_recovery_demands_exactly_the_proofs_the_release_workflow_runs() -> None:
    """The list named two preflight jobs no release had run for two versions, so
    every recovery was refused at the moment somebody needed one."""
    names = _reported_names()
    after_publication = {
        VERIFY.ASSEMBLY_JOB,
        VERIFY.CANDIDATE_JOB,
        VERIFY.SKIPPED_DEPLOY_JOB,
        VERIFY.POST_DEPLOY_JOB,
        *VERIFY.OPTIONAL_JOBS,
    }
    assert after_publication <= set(names)
    qualified = [
        name for job, group in names.items() if job not in after_publication for name in group
    ]
    assert sorted(VERIFY.QUALIFIED_JOBS) == sorted(qualified)
    assert VERIFY.DEPLOY_JOB in names[VERIFY.SKIPPED_DEPLOY_JOB]


def test_recovery_accepts_the_jobs_a_stopped_release_leaves_skipped() -> None:
    run = _run()
    run["jobs"] += [
        {"name": "publish-client-packages", "conclusion": "skipped"},
        {"name": "resume-client-packages", "conclusion": "skipped"},
        {"name": "cleanup-unpublished-version-claim", "conclusion": "success"},
    ]
    VERIFY.verify_recovery_run(run, RUN_ID, SOURCE)
    run["jobs"][-2]["conclusion"] = "failure"
    with pytest.raises(ValueError, match="resume-client-packages"):
        VERIFY.verify_recovery_run(run, RUN_ID, SOURCE)
