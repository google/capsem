"""Stable refuses to start while the nightly rehearsal is not passing."""

from __future__ import annotations

import json
import subprocess
from datetime import UTC, datetime, timedelta
from types import SimpleNamespace

import pytest
from capsem_builder.release.tools.nightly_proof import MAX_AGE, require_passing_nightly

NOW = datetime(2026, 12, 27, 20, tzinfo=UTC)
TESTED = "a" * 40
SOURCE = "b" * 40


class Runner:
    def __init__(self, *, contained: bool = True, **changed: object) -> None:
        finished = (NOW - timedelta(hours=1)).strftime("%Y-%m-%dT%H:%M:%SZ")
        self.rows = [
            {"databaseId": 7, "headSha": TESTED, "conclusion": "success", "updatedAt": finished, **changed}
        ]
        self.contained = contained
        self.calls: list[tuple[str, ...]] = []

    def run(self, argv, *, capture=False, env=None):
        self.calls.append(tuple(argv))
        if argv[0] == "gh":
            return SimpleNamespace(stdout=json.dumps(self.rows))
        if not self.contained:
            raise subprocess.CalledProcessError(1, argv)
        return SimpleNamespace(stdout="")


def test_a_recent_pass_on_a_contained_commit_is_accepted() -> None:
    runner = Runner()
    require_passing_nightly(runner, SOURCE, now=NOW)

    query, containment = runner.calls
    assert query[query.index("--branch") + 1] == "main"
    assert query[query.index("--status") + 1] == "completed"
    assert containment == ("git", "merge-base", "--is-ancestor", TESTED, SOURCE)


@pytest.mark.parametrize("conclusion", ["failure", "cancelled", "timed_out"])
def test_any_other_ending_is_refused(conclusion: str) -> None:
    with pytest.raises(RuntimeError, match=f"run 7, ended in {conclusion}"):
        require_passing_nightly(Runner(conclusion=conclusion), SOURCE, now=NOW)


def test_an_old_pass_is_refused() -> None:
    old = (NOW - MAX_AGE - timedelta(hours=1)).strftime("%Y-%m-%dT%H:%M:%SZ")
    with pytest.raises(RuntimeError, match="passed 49 hours ago"):
        require_passing_nightly(Runner(updatedAt=old), SOURCE, now=NOW)


def test_a_pass_on_a_commit_outside_the_release_is_refused() -> None:
    with pytest.raises(RuntimeError, match="does not contain"):
        require_passing_nightly(Runner(contained=False), SOURCE, now=NOW)


def test_no_finished_nightly_is_refused() -> None:
    runner = Runner()
    runner.rows = []
    with pytest.raises(RuntimeError, match="no nightly has finished"):
        require_passing_nightly(runner, SOURCE, now=NOW)
