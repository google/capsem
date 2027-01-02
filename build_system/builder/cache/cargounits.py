"""Cargo target directories retained one compilation unit at a time.

Cargo names every artifact of a unit with the same 16-hex metadata hash:
its fingerprint, build-script output, libraries, dep-info, executables and
the signed copies `run_signed.sh` publishes beside them. A unit is therefore
the removable generation: taking all of it forces a clean rebuild, while
taking part of it could leave outputs a surviving fingerprint vouches for.
The fingerprint is listed first so an interrupted removal can only err
towards rebuilding.

Every gate prefix salts workspace units with its checkout path, so each
source state leaves a complete set behind; retention that knew only
`incremental/` reclaimed none of them (issue #205).

The salt is what keeps an older checkout from taking a newer one's unit as
fresh on mtime alone, so the copies cannot be shared on the pinned
toolchain (content-hash freshness is still `-Zchecksum-freshness`). They
are bounded by owner instead (issue #276): the workspace wrapper writes the
compiling checkout into each unit's fingerprint directory, a unit whose
checkout is gone is reclaimed outright, and under pressure other checkouts'
units go first, then shared or unrecorded ones, and the working set -- the
calling checkout and the cache authority -- last.

An uplifted binary such as `debug/capsem-admin` has no unit hash, but each
signed copy `run_signed.sh` publishes beside it is keyed by the source's
inode and ctime, so every rebuild adds one. Each copy and its receipt are a
generation of their own, receipt first so an interrupted removal can only
force a re-sign; unrecognised, they once held 71 GB outside every unit.
"""

from __future__ import annotations

import os
import re
from pathlib import Path

from .leases import held_locks
from .measure import measure
from .models import CacheEntry, StageInventory

#: Scanned in this order; the first member of a unit is its fingerprint.
UNIT_DIRECTORIES = (".fingerprint", "build", "deps", "examples", "incremental")
_UNIT_HASH = re.compile(r"-([0-9a-f]{16})(?=[.-]|$)")
#: A signed copy of an uplifted binary, or its abandoned staging file.
_SIGNED_COPY = re.compile(r"\.run-signed-.+-([0-9a-f]{64})(?:\.tmp\.\d+)?")
#: `run_signed.sh` keeps one receipt per copy here, named by the copy's key.
SIGNED_RECEIPTS = ".run-signed"
#: A symlink to the compiling checkout, written by `rustc-workspace-wrapper.sh`
#: beside Cargo's fingerprint. A link, not a file: reading it moves no atime,
#: so it never disturbs the LRU clock, and a measure never counts it.
OWNER_FILE = "capsem-owner"
#: One file per gate copy whose source may return at the same path, named as the
#: copy is (`gate.prefixtimes`). Its units are not orphans while it is listed.
SOURCE_TIMES = ".source-times"
#: Eviction tiers, lowest first: another checkout's, shared or unrecorded,
#: then the working set.
OTHER_CHECKOUT, SHARED, WORKING_SET = 0, 1, 2


def _ownership(
    fingerprint: Path, working_set: frozenset[Path], returning: frozenset[str]
) -> tuple[bool, int]:
    """Whether a unit's checkout is gone, and its eviction tier."""
    try:
        owner = Path(os.readlink(fingerprint / OWNER_FILE))
    except (FileNotFoundError, NotADirectoryError, OSError):
        return False, SHARED
    if not owner.is_absolute():
        return False, SHARED
    if not owner.exists():
        return owner.name not in returning, OTHER_CHECKOUT
    return False, WORKING_SET if owner.resolve() in working_set else OTHER_CHECKOUT


def unit_entries(
    stage_root: Path,
    target_roots: tuple[Path, ...],
    allocated_seen: set[tuple[int, int]],
    *,
    protected: bool,
    working_set: frozenset[Path] = frozenset(),
) -> tuple[tuple[CacheEntry, ...], frozenset[Path]]:
    """Every unit under the target roots, and the paths they account for."""
    working_set = frozenset(path.resolve() for path in working_set)
    times = stage_root / SOURCE_TIMES
    returning = frozenset(path.name for path in times.iterdir()) if times.is_dir() else frozenset()
    entries: list[CacheEntry] = []
    accounted: set[Path] = set()
    for target_root in target_roots:
        groups: dict[str, list[Path]] = {}
        for directory in UNIT_DIRECTORIES:
            parent = stage_root / target_root / directory
            if parent.is_symlink() or not parent.is_dir():
                continue
            for child in sorted(parent.iterdir(), key=lambda item: item.name):
                found = _UNIT_HASH.search(child.name)
                # Unhashed pieces, such as incremental sessions, stand alone.
                unit = found.group(1) if found else f"{directory}/{child.name}"
                groups.setdefault(f"{target_root.as_posix()}/{unit}", []).append(child)
        top = stage_root / target_root
        if not top.is_symlink() and top.is_dir():
            for child in sorted(top.iterdir(), key=lambda item: item.name):
                found = _SIGNED_COPY.fullmatch(child.name)
                if not found:
                    continue
                members = groups.setdefault(f"{target_root.as_posix()}/signed/{found.group(1)}", [])
                receipt = top / SIGNED_RECEIPTS / found.group(1)
                if not members and receipt.is_file():
                    members.append(receipt)
                members.append(child)
        for key, members in groups.items():
            measured = [measure(member, allocated_seen) for member in members]
            relative = [member.relative_to(stage_root) for member in members]
            accounted.update(members)
            orphaned, rank = _ownership(members[0], working_set, returning)
            entries.append(
                CacheEntry(
                    key=key,
                    relative_path=relative[0],
                    member_paths=tuple(relative[1:]),
                    logical_bytes=sum(item.logical_bytes for item in measured),
                    allocated_bytes=sum(item.allocated_bytes for item in measured),
                    created_ns=min(item.last_used_ns for item in measured),
                    last_used_ns=max(item.last_used_ns for item in measured),
                    protected=protected,
                    orphaned=orphaned,
                    retain_rank=rank,
                )
            )
    return tuple(entries), frozenset(accounted)


#: How many of the largest unselectable paths an inventory names.
LARGEST_UNSELECTABLE = 5


def unaccounted_size(
    root: Path,
    accounted: frozenset[Path],
    allocated_seen: set[tuple[int, int]],
    walk: tuple[Path, ...] = (),
) -> tuple[int, int, tuple[str, ...]]:
    """Bytes under `root` outside every unit, each counted once, and the
    largest such paths: no retention can select them, so they must be named
    when they pin a stage above its maximum."""
    # The root and every `walk` directory (a Cargo target root, where uplifted
    # binaries sit) are always walked, so the largest paths name files rather
    # than the directory that holds them.
    ancestors: set[Path] = {root, *(root / directory for directory in walk)}
    for member in accounted:
        parent = member.parent
        while parent != root and parent != parent.parent:
            ancestors.add(parent)
            parent = parent.parent
    leaves: list[tuple[int, Path]] = []

    def visit(path: Path) -> tuple[int, int]:
        if path in accounted or path.is_symlink() or not path.exists():
            return 0, 0
        if path.is_dir() and path in ancestors:
            logical = allocated = 0
            for child in path.iterdir():
                child_logical, child_allocated = visit(child)
                logical += child_logical
                allocated += child_allocated
            return logical, allocated
        measured = measure(path, allocated_seen)
        leaves.append((min(measured.logical_bytes, measured.allocated_bytes), path))
        return measured.logical_bytes, measured.allocated_bytes

    logical, allocated = visit(root)
    leaves.sort(key=lambda leaf: (-leaf[0], leaf[1]))
    largest = tuple(
        f"{path.relative_to(root).as_posix()} ({size} bytes)"
        for size, path in leaves[:LARGEST_UNSELECTABLE]
        if size
    )
    return logical, allocated, largest


def cargo_inventory(
    stage_id, stage_root: Path, stage_policy, allocated_seen, working_set: frozenset[Path]
) -> StageInventory:
    """A Cargo stage as its compilation units, everything else accounted beside them."""
    for target_root in stage_policy.cargo_target_roots:
        resolved = (stage_root / target_root).resolve()
        if stage_root.is_dir() and not resolved.is_relative_to(stage_root.resolve()):
            raise ValueError(f"cache entry root escapes its stage: {stage_root / target_root}")
    held = held_locks(stage_root, stage_policy.mutation_locks)
    busy = bool(held)
    entries, accounted = unit_entries(
        stage_root,
        stage_policy.cargo_target_roots,
        allocated_seen,
        protected=busy,
        working_set=working_set,
    )
    other_logical, other_allocated, largest = unaccounted_size(
        stage_root, accounted, allocated_seen, stage_policy.cargo_target_roots
    )
    return StageInventory(
        stage_id=stage_id,
        path=stage_root,
        logical_bytes=sum(entry.logical_bytes for entry in entries) + other_logical,
        allocated_bytes=sum(entry.allocated_bytes for entry in entries) + other_allocated,
        protected_bytes=sum(entry.budget_bytes for entry in entries if entry.protected),
        entries=entries,
        held_locks=held,
        unselectable_bytes=min(other_logical, other_allocated),
        largest_unselectable=largest,
    )
