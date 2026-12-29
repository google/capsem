"""Two claims readers act on: which macOS they need, and which rules work."""

from __future__ import annotations

import re
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DOCS = ROOT / "web/docs/src/content/docs"
PAGES = [
    path
    for root, pattern in ((DOCS, "*.md*"), (ROOT / "skills", "*.md"))
    for path in root.rglob(pattern)
    if path.is_file() and "releases" not in path.relative_to(root).parts
]
GATE = tomllib.loads((ROOT / "config/gate.toml").read_text(encoding="utf-8"))
RULE = re.compile(r"^match = .*\bfile\.read\b", re.MULTILINE)


def test_every_page_names_the_supported_macos() -> None:
    major = GATE["platforms"]["macos"]["minimum_version"].split(".")[0]
    assert len(PAGES) > 50

    stale = [
        f"{path.relative_to(ROOT)}: macOS {named}+"
        for path in PAGES
        for named in re.findall(r"macOS (\d+)\+", path.read_text(encoding="utf-8"))
        if named != major
    ]
    assert not stale, stale


def test_no_page_teaches_a_file_read_rule() -> None:
    """Nothing reports file reads yet, so such a rule is accepted and never matches."""
    taught = [
        path.relative_to(ROOT).as_posix() for path in PAGES if RULE.search(path.read_text(encoding="utf-8"))
    ]
    assert not taught, taught

    policy = (DOCS / "security/policy.md").read_text(encoding="utf-8")
    assert "`file.read` rules do not match anything yet" in " ".join(policy.split())
