"""A failing schedule keeps exactly one issue open, and success closes it."""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[3]
ACTION = ROOT / ".github/actions/scheduled-run-alert/action.yaml"
TITLE = "The nightly release rehearsal is failing"


@pytest.mark.parametrize(("outcome", "open_issue", "expected"), [
    ("failure", "", "create"),
    ("cancelled", "", "create"),
    ("failure", "31", None),
    ("success", "31", "close"),
    ("success", "", None),
])
def test_one_issue_tracks_the_whole_outage(outcome: str, open_issue: str, expected: str | None, tmp_path: Path) -> None:
    calls = tmp_path / "calls"
    gh = tmp_path / "gh"
    gh.write_text('#!/bin/sh\necho "$2 $3" >> "$CALLS"\n[ "$2" = list ] && echo "$OPEN_ISSUE"\nexit 0\n')
    gh.chmod(0o755)
    script = yaml.safe_load(ACTION.read_text(encoding="utf-8"))["runs"]["steps"][0]["run"]
    subprocess.run(["bash", "-c", script], check=True, timeout=10, env={
        "PATH": f"{tmp_path}:{os.environ['PATH']}", "CALLS": str(calls), "OPEN_ISSUE": open_issue,
        "ALERT_TITLE": TITLE, "OUTCOME": outcome, "GH_TOKEN": "unused", "GITHUB_REPOSITORY": "google/capsem",
        "GITHUB_SERVER_URL": "https://github.com", "GITHUB_RUN_ID": "1",
    })
    acted = [line.split()[0] for line in calls.read_text().splitlines()][1:]
    assert acted == ([expected] if expected else [])


@pytest.mark.parametrize(("name", "job"), [("release-nightly.yaml", "nightly-release"), ("security-audit.yaml", "audit")])
def test_unattended_schedules_report_their_failures(name: str, job: str) -> None:
    workflow = yaml.safe_load((ROOT / ".github/workflows" / name).read_text(encoding="utf-8"))
    alert = workflow["jobs"][job]["steps"][-1]
    assert alert["uses"] == "./.github/actions/scheduled-run-alert"
    assert alert["if"].startswith("${{ always()"), "a failed or timed-out job must still report"
    assert workflow["permissions"]["issues"] == "write"
