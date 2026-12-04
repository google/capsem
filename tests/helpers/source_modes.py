"""Inspect canonical source ownership and file modes through Git."""

from __future__ import annotations

import subprocess
from pathlib import Path

_REGULAR_FILE_MODES = {
    "100644": 0o644,
    "100755": 0o755,
}


def path_is_gitignored(root: Path, relative: str) -> bool:
    """Ask Git about the first link, which is the path it tracks or ignores."""
    candidate = root
    for part in Path(relative).parts:
        candidate /= part
        if candidate.is_symlink():
            relative = candidate.relative_to(root).as_posix()
            break
    result = subprocess.run(
        ("git", "check-ignore", "--quiet", "--", relative),
        cwd=root,
        check=False,
    )
    return result.returncode == 0


def tracked_source_modes(root: Path, owner: Path) -> dict[str, int]:
    """Return Git's reviewed modes for the regular files below ``owner``."""
    owner_relative = owner.relative_to(root)
    result = subprocess.run(
        (
            "git",
            "ls-files",
            "--stage",
            "-z",
            "--",
            owner_relative.as_posix(),
        ),
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
    )

    modes: dict[str, int] = {}
    for entry in result.stdout.split("\0"):
        if not entry:
            continue
        metadata, path = entry.split("\t", maxsplit=1)
        mode, _object_id, stage = metadata.split()
        if stage != "0" or mode not in _REGULAR_FILE_MODES:
            raise AssertionError(f"unexpected Git index entry for {path}: {metadata}")
        relative = Path(path).relative_to(owner_relative).as_posix()
        modes[relative] = _REGULAR_FILE_MODES[mode]
    return modes
