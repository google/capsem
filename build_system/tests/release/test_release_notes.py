"""What `create-release` writes into the GitHub release.

The job has been skipped in every one of the twenty-two binary release
attempts so far, so nothing it does had ever run. These are the first tests
of it.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

import pytest
import yaml
from capsem_builder.release.tools import write_release_notes as notes

PROJECT_ROOT = Path(__file__).resolve().parents[3]

COMMIT = "4391e6d249f2c0a1b3d4e5f60718293a4b5c6d7e"
FIELDS = {
    "commit": COMMIT,
    "repository": "google/capsem",
    "manifest_url": "https://release.capsem.org/stable/assets.json",
}


def test_the_commit_survives_into_the_notes() -> None:
    """The bug: a heredoc ran it as a command and wrote nothing in its place."""
    body = notes.render(**FIELDS)
    assert f"Qualified source: `{COMMIT}`." in body


def test_the_changelog_link_points_at_the_qualified_commit() -> None:
    body = notes.render(**FIELDS)
    assert f"https://github.com/google/capsem/blob/{COMMIT}/CHANGELOG.md" in body


def test_the_asset_manifest_url_is_named() -> None:
    assert FIELDS["manifest_url"] in notes.render(**FIELDS)


@pytest.mark.parametrize("missing", sorted(FIELDS))
def test_an_empty_value_refuses_instead_of_shipping_a_gap(missing: str) -> None:
    """Shell expanded an unset variable to nothing and exited 0."""
    with pytest.raises(SystemExit, match="cannot write release notes"):
        notes.render(**{**FIELDS, missing: ""})


def test_the_workflow_calls_this_script() -> None:
    workflow = (PROJECT_ROOT / ".github" / "workflows" / "release.yaml").read_text(
        encoding="utf-8"
    )
    assert "build_system/scripts/release/write-release-notes.py" in workflow
    assert "Qualified source:" not in workflow, "the heredoc is still there"


def _history(root: Path) -> str:
    """A maintainer's repository with outside work before and after v1.0.0."""
    def git(*argv: str, name: str = "Elie Bursztein", email: str = "github@elie.net") -> None:
        subprocess.run(
            ["git", "-c", f"user.name={name}", "-c", f"user.email={email}", "-c", "commit.gpgsign=false",
             "-c", "tag.gpgsign=false", *argv], cwd=root, check=True, capture_output=True,
        )

    def commit(message: str, **author: str) -> None:
        git("commit", "--allow-empty", "-m", message, **author)

    root.mkdir()
    git("init", "-q")
    commit("feat: earlier\n\nFrom #1 by @before.")
    git("tag", "v1.0.0")
    commit("fix: adapted\n\nFrom #12 by @adapted, with a test added.")
    commit("fix: reported\n\nReported in #13 by @grace. Based on #14 by @grace.")
    commit("fix: kept author", name="Kept", email="123+kept@users.noreply.github.com")
    commit("fix: no login", name="Named Person", email="person@example.com")
    commit("chore: ours")
    return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()


def test_launcher_forwards_the_output_argument(tmp_path: Path) -> None:
    output = tmp_path / "release-notes.md"
    commit = _history(tmp_path / "repo")
    result = subprocess.run(
        [sys.executable, "-I", str(PROJECT_ROOT / "build_system/scripts/release/write-release-notes.py"), str(output)],
        cwd=tmp_path / "repo",
        env={
            **os.environ,
            "GITHUB_REPOSITORY": FIELDS["repository"],
            "ASSET_MANIFEST_URL": FIELDS["manifest_url"],
            "SOURCE_COMMIT": commit,
            "RELEASE_TAG": "v1.1.0",
        },
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode == 0, result.stderr
    body = output.read_text(encoding="utf-8")
    assert f"Qualified source: `{commit}`." in body
    assert (
        "- @adapted (#12)\n- @grace (#13, #14)\n- @kept\n- Named Person\n" in body
    ), "every outside contributor since the previous version is thanked"
    assert "@before" not in body


def test_missing_history_refuses_instead_of_forgetting_people(tmp_path: Path) -> None:
    _history(tmp_path / "repo")
    with pytest.raises(SystemExit, match="fetch the full history"):
        notes.contributors(tmp_path / "repo", "HEAD", "v1.0.0")


def test_the_notes_job_fetches_the_history_it_credits() -> None:
    workflow = yaml.safe_load((PROJECT_ROOT / ".github/workflows/release.yaml").read_text(encoding="utf-8"))
    steps = workflow["jobs"]["create-release"]["steps"]
    checkout = next(step for step in steps if step.get("uses", "").startswith("actions/checkout@"))
    assert checkout["with"]["fetch-depth"] == 0
