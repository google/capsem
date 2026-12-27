"""Render the GitHub release notes for a binary release.

This was a heredoc in `create-release`. Its tag was unquoted, so the backticks
around the commit hash were command substitution: bash ran the hash as a
program and substituted nothing, leaving "Qualified source: ." and exiting 0.

A missing value is the failure worth catching, and a shell heredoc cannot
catch it -- an unset variable expands to empty and the notes ship incomplete.
Here it raises.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
from pathlib import Path

MAINTAINERS = frozenset({"github@elie.net"})
# "From #12 by @someone", "Reported in #12 by @someone", in any commit body.
CREDIT = re.compile(r"#(\d+) by @([A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)")
NOREPLY = re.compile(r"(?:\d+\+)?([A-Za-z0-9-]+)@users\.noreply\.github\.com\Z")
VERSION_TAG = re.compile(r"v(\d+)\.(\d+)\.(\d+)\Z")

CHANGELOG = "https://github.com/{repository}/blob/{commit}/CHANGELOG.md"


def _git(root: Path, *argv: str) -> str:
    return subprocess.check_output(("git", *argv), cwd=root, text=True)


def contributors(root: Path, commit: str, tag: str) -> dict[str, set[int]]:
    """Everyone outside the project credited since the previous version."""
    current = VERSION_TAG.fullmatch(tag)
    if current is None:
        raise SystemExit(f"cannot write release notes: {tag!r} is not a version tag")
    earlier = [
        match for name in _git(root, "tag", "--list", "v*").split()
        if (match := VERSION_TAG.fullmatch(name))
        and tuple(map(int, match.groups())) < tuple(map(int, current.groups()))
    ]
    if not earlier:
        raise SystemExit("cannot write release notes: no earlier version tag; fetch the full history")
    previous = max(earlier, key=lambda match: tuple(map(int, match.groups())))[0]
    credited: dict[str, set[int]] = {}
    for entry in _git(root, "log", f"{previous}..{commit}", "--format=%an%x1f%ae%x1f%B%x1e").split("\x1e"):
        if not entry.strip():
            continue
        name, email, body = entry.strip().split("\x1f", 2)
        credits = CREDIT.findall(body)
        for number, login in credits:
            credited.setdefault(f"@{login}", set()).add(int(number))
        if email not in MAINTAINERS and not credits:
            login = NOREPLY.fullmatch(email)
            credited.setdefault(f"@{login[1]}" if login else name, set())
    return credited


def thanks(credited: dict[str, set[int]]) -> str:
    if not credited:
        return ""
    lines = "".join(
        f"- {who}" + (f" ({', '.join(f'#{number}' for number in sorted(numbers))})" if numbers else "") + "\n"
        for who, numbers in sorted(credited.items(), key=lambda item: item[0].lower())
    )
    return f"### Thank you\n\nThis release includes work from people outside the project:\n\n{lines}\n"


def render(*, commit: str, repository: str, manifest_url: str, credits: str = "") -> str:
    for name, value in (
        ("SOURCE_COMMIT", commit),
        ("GITHUB_REPOSITORY", repository),
        ("ASSET_MANIFEST_URL", manifest_url),
    ):
        if not value.strip():
            raise SystemExit(f"cannot write release notes: {name} is empty")

    changelog = CHANGELOG.format(repository=repository, commit=commit)
    return (
        f"Qualified source: `{commit}`.\n"
        "\n"
        f"See [CHANGELOG.md]({changelog}) for details.\n"
        "\n"
        f"{credits}"
        "### VM Assets\n"
        "\n"
        f"VM assets are released independently at {manifest_url}.\n"
    )


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        raise SystemExit("usage: write-release-notes.py <output-path>")

    commit = os.environ.get("SOURCE_COMMIT", "")
    notes = render(
        commit=commit,
        repository=os.environ.get("GITHUB_REPOSITORY", ""),
        manifest_url=os.environ.get("ASSET_MANIFEST_URL", ""),
        credits=thanks(contributors(Path.cwd(), commit, os.environ.get("RELEASE_TAG", ""))),
    )
    with open(argv[1], "w", encoding="utf-8") as handle:
        handle.write(notes)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
