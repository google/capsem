"""Prove a failed release run reached verified channel deployment."""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Any

SOURCE_COMMIT = re.compile(r"[0-9a-f]{40}\Z")
ASSEMBLY_JOB = "assemble-release-channel"
CANDIDATE_JOB = "verify-release-candidate"
DEPLOY_JOB = "deploy-release-channel / Publish generated channel"
SKIPPED_DEPLOY_JOB = "deploy-release-channel"
POST_DEPLOY_JOB = "verify-release-downloads"
#: Jobs a release run may leave skipped: each belongs to another kind of run.
OPTIONAL_JOBS = frozenset(
    {
        "cleanup-unpublished-version-claim",
        "publish-client-packages",
        "resume-client-packages",
    }
)
#: Every proof a native release run makes before it publishes, by the name
#: GitHub reports. `test_release_recovery_run.py` derives the same names from
#: release.yaml, so a renamed or divided job cannot leave recovery demanding one
#: that no longer runs.
QUALIFIED_JOBS = (
    "source-identity",
    "client-publication-prerequisites",
    "runtime-preflight / Verify the public runtime graph",
    "fast-gate / static",
    "advisories / audit",
    "Resolve serialized channel source manifest",
    "preflight",
    "build-app-linux (x86_64, ubuntu-24.04)",
    "build-app-linux (arm64, ubuntu-24.04-arm)",
    "build-app-macos",
    "Author binary candidate source manifest",
    "Binary pairing gate (broad)",
    "Binary pairing gate (machine)",
    "Binary pairing gate (measured)",
    "Binary pairing gate (installed)",
    "Install exact candidate macOS package",
    "Install exact candidate Linux package (x86_64)",
    "Install exact candidate Linux package (arm64)",
    "prepare-pairing-preview",
    "publish-pairing-preview / publish",
    "rehearse-client-publication",
    "create-release",
)


def verify_recovery_run(
    run: dict[str, Any],
    run_id: str,
    source_commit: str,
    *,
    failed_job: str = DEPLOY_JOB,
) -> None:
    """Reject recovery unless every edge before channel deployment passed."""
    if failed_job not in {ASSEMBLY_JOB, DEPLOY_JOB}:
        raise ValueError(f"unsupported recovery failure job: {failed_job}")
    if SOURCE_COMMIT.fullmatch(source_commit) is None:
        raise ValueError("source commit must be 40-character lowercase hexadecimal")
    expected = {
        "databaseId": int(run_id),
        "headSha": source_commit,
        "headBranch": f"capsem-source-{source_commit}",
        "event": "workflow_dispatch",
        "workflowName": "Release",
        "status": "completed",
        "conclusion": "failure",
    }
    mismatches = {
        field: {"expected": value, "actual": run.get(field)}
        for field, value in expected.items()
        if run.get(field) != value
    }
    if mismatches:
        raise ValueError(f"release recovery run identity mismatch: {mismatches}")

    jobs = run.get("jobs")
    if not isinstance(jobs, list):
        raise ValueError("release recovery run has no job list")
    conclusions: dict[str, str] = {}
    for job in jobs:
        if not isinstance(job, dict):
            raise ValueError("release recovery run contains a malformed job")
        name = job.get("name")
        conclusion = job.get("conclusion")
        if not isinstance(name, str) or not isinstance(conclusion, str):
            raise ValueError(f"release recovery run contains a malformed job: {job}")
        if name in conclusions:
            raise ValueError(f"release recovery run contains duplicate job {name!r}")
        conclusions[name] = conclusion

    required = dict.fromkeys(QUALIFIED_JOBS, "success")
    if failed_job == ASSEMBLY_JOB:
        required.update(
            {
                ASSEMBLY_JOB: "failure",
                CANDIDATE_JOB: "skipped",
                SKIPPED_DEPLOY_JOB: "skipped",
                POST_DEPLOY_JOB: "skipped",
            }
        )
    else:
        required.update(
            {
                ASSEMBLY_JOB: "success",
                CANDIDATE_JOB: "success",
                DEPLOY_JOB: "failure",
                POST_DEPLOY_JOB: "skipped",
            }
        )
    failures = {
        name: {"expected": conclusion, "actual": conclusions.get(name)}
        for name, conclusion in required.items()
        if conclusions.get(name) != conclusion
    }
    unexpected = {
        name: conclusion
        for name, conclusion in conclusions.items()
        if name not in required
        and conclusion != "success"
        and not (name in OPTIONAL_JOBS and conclusion == "skipped")
    }
    if failures or unexpected:
        stage = "deployment" if failed_job == DEPLOY_JOB else failed_job
        raise ValueError(
            f"release recovery run did not stop only at {stage}: "
            f"required={failures}, unexpected={unexpected}"
        )


CLIENT_JOB = "publish-client-packages / publish"
CLIENT_QUALIFIED_JOBS = (
    *QUALIFIED_JOBS,
    ASSEMBLY_JOB, CANDIDATE_JOB, DEPLOY_JOB, POST_DEPLOY_JOB,
)


def verify_client_recovery_run(run: dict[str, Any], run_id: str, source: str) -> None:
    """Only resume a registry failure after every native publication proof passed."""
    expected = {"databaseId": int(run_id), "headSha": source,
                "headBranch": f"capsem-source-{source}", "event": "workflow_dispatch",
                "workflowName": "Release", "status": "completed", "conclusion": "failure"}
    if SOURCE_COMMIT.fullmatch(source) is None or any(run.get(k) != v for k, v in expected.items()):
        raise ValueError("client recovery requires the exact completed native release run")
    jobs = run.get("jobs")
    if not isinstance(jobs, list) or any(not isinstance(job, dict) for job in jobs):
        raise ValueError("client recovery requires a complete job inventory")
    conclusions = {job.get("name"): job.get("conclusion") for job in jobs}
    if len(conclusions) != len(jobs):
        raise ValueError("duplicate client recovery jobs")
    required = dict.fromkeys(CLIENT_QUALIFIED_JOBS, "success")
    required[CLIENT_JOB] = "failure"
    if any(conclusions.get(name) != result for name, result in required.items()):
        raise ValueError("native release proof was incomplete before client publication")
    for name, result in conclusions.items():
        if name in OPTIONAL_JOBS and result == "skipped":
            continue
        if name not in required and result != "success":
            raise ValueError("another failed or skipped job prevents client recovery")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", type=Path, required=True)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--failed-job", choices=(ASSEMBLY_JOB, DEPLOY_JOB), default=DEPLOY_JOB)
    args = parser.parse_args()
    try:
        run = json.loads(args.run.read_text(encoding="utf-8"))
        if not isinstance(run, dict):
            raise ValueError("release recovery run JSON must be an object")
        verify_recovery_run(
            run,
            args.run_id,
            args.source_commit,
            failed_job=args.failed_job,
        )
    except (OSError, ValueError, json.JSONDecodeError) as error:
        print(f"release recovery refused: {error}", file=sys.stderr)
        return 1
    print(f"release run {args.run_id} may resume verified channel deployment")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
