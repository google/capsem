"""A stable release starts only from a release process that works tonight.

The nightly is the full rehearsal of a release. It failed for weeks before
0.8.0 while stable attempts went ahead anyway, and each one found the same
breakage hours in. So the newest finished nightly on `main` must have passed,
recently, on a commit this release contains.
"""

from __future__ import annotations

import json
import subprocess
from collections.abc import Sequence
from datetime import UTC, datetime, timedelta
from typing import Any, Protocol

WORKFLOW = "release-nightly.yaml"
#: One missed night is tolerated. Two mean nobody is looking.
MAX_AGE = timedelta(hours=48)
RERUN = f"run `gh workflow run {WORKFLOW} --ref main` and release when it passes"


class ProofRunner(Protocol):
    def run(
        self,
        argv: Sequence[str],
        *,
        capture: bool = False,
        env: dict[str, str] | None = None,
    ) -> Any: ...


def require_passing_nightly(
    runner: ProofRunner, source_commit: str, *, now: datetime | None = None
) -> None:
    """Refuse a stable release the last nightly does not vouch for."""
    raw = runner.run(
        (
            "gh", "run", "list", "--workflow", WORKFLOW, "--branch", "main",
            "--status", "completed", "--limit", "1",
            "--json", "databaseId,headSha,conclusion,updatedAt",
        ),
        capture=True,
    ).stdout
    rows = json.loads(raw or "[]")
    if not rows:
        raise RuntimeError(f"no nightly has finished on main; {RERUN}")
    row = rows[0]
    run, tested = row["databaseId"], row["headSha"]
    if row["conclusion"] != "success":
        raise RuntimeError(f"the last nightly, run {run}, ended in {row['conclusion']}; fix it, then {RERUN}")
    age = (now or datetime.now(UTC)) - datetime.fromisoformat(row["updatedAt"])
    if age > MAX_AGE:
        hours = int(age.total_seconds() // 3600)
        raise RuntimeError(f"the last nightly, run {run}, passed {hours} hours ago; {RERUN}")
    try:
        runner.run(("git", "merge-base", "--is-ancestor", tested, source_commit))
    except subprocess.CalledProcessError as error:
        raise RuntimeError(
            f"the last nightly, run {run}, tested {tested}, which {source_commit} does not "
            f"contain; {RERUN}"
        ) from error
