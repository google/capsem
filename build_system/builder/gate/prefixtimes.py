"""Give every private copy of one source the same file times.

Cargo decides what to compile from file times, and a copy's path already names
its exact bytes. Without this, each copy was newer than the objects its
identical predecessor had built, and every gate command compiled the workspace
again.

The times are a claim: every object in the shared build directory that names
this path was compiled from these bytes. So a record exists only after a run
that passed and left its source alone. It is taken, not read, when a copy is
made: a run that fails, or is killed, leaves none. Nor does a run that wrote a
source file and restored it, times included, because no program can set a
file's change time.

A crate outside the Cargo workspace is different: its object does not name a
path, so copies of any source, and builds outside the gate, write the same one.
One record serves them all. It names the bytes it speaks for, and any such
object compiled after it was made ends it.

Records live in the build directory they speak for, and go when it goes.
"""

from __future__ import annotations

import os
import time
from pathlib import Path
from typing import NamedTuple

from .. import crypto
from ..cache.cargounits import SOURCE_TIMES
from . import cargotarget, snapshot
from .config import GateConfig

#: The one record of the crates outside the workspace.
SHARED = "shared"
#: Where Cargo notes when it began a unit: `<profile>/`, `<triple>/<profile>/`
#: and a coverage target's own.
_STARTED = tuple(f"{'*/' * depth}.fingerprint/{{crate}}-*/invoked.timestamp" for depth in (1, 2, 3))


class Settled(NamedTuple):
    """One copy's file times, and when its files were last written."""

    stamp: int
    shared: str
    files: dict[Path, int]
    written: int


def records(config: GateConfig) -> Path:
    return cargotarget.path(config) / SOURCE_TIMES


def _shared_identity(config: GateConfig, prefix: Path, files: list[Path]) -> str:
    digest = crypto.blake3()
    for name in sorted(files):
        if name.is_relative_to(config.prefix.shared_sources):
            digest.update(f"{name}\0{crypto.digest_file(prefix / name)}\0".encode())
    return digest.hexdigest()


def _shared_stamp(config: GateConfig, prefix: Path, identity: str) -> int | None:
    """The shared crates' recorded time, if their objects are still of these bytes."""
    record = records(config) / SHARED
    if not record.is_file():
        return None
    recorded, stamp = record.read_text(encoding="ascii").split()
    made = record.stat().st_mtime_ns
    record.unlink()
    target = cargotarget.path(config)
    later = any(
        started.stat().st_mtime_ns > made
        for crate in (prefix / config.prefix.shared_sources).glob("*")
        for pattern in _STARTED
        for started in target.glob(pattern.format(crate=crate.name))
    )
    return None if later or recorded != identity else int(stamp)


def settle(config: GateConfig, prefix: Path) -> Settled:
    """Set the times of a new copy: an identical earlier copy's, or the present."""
    now = time.time_ns()
    record = records(config) / prefix.name
    stamp = int(record.read_text(encoding="ascii")) if record.is_file() else now
    record.unlink(missing_ok=True)
    files = snapshot.subject(prefix)
    identity = _shared_identity(config, prefix, files)
    shared = _shared_stamp(config, prefix, identity) or now
    # A build script may watch a directory, whose own time Cargo then reads.
    folders = {parent for name in files for parent in name.parents}
    times = {
        name: shared if name.is_relative_to(config.prefix.shared_sources) else stamp
        for name in (*files, *folders)
    }
    for name, moment in times.items():
        os.utime(prefix / name, ns=(moment, moment), follow_symlinks=False)
    written = max(((prefix / name).lstat().st_ctime_ns for name in files), default=0)
    return Settled(stamp, f"{identity} {shared}", {name: times[name] for name in files}, written)


def forget_shared(config: GateConfig) -> None:
    """A resumed copy compiles whatever its source has become."""
    (records(config) / SHARED).unlink(missing_ok=True)


def _was_written(path: Path, stamp: int, written: int) -> bool:
    """Linking a file changes its change time as writing does: pnpm links the
    web packages of the checkout. Only such a file is judged by its own time."""
    found = path.lstat()
    return found.st_mtime_ns != stamp if found.st_nlink > 1 else found.st_ctime_ns > written


def record(config: GateConfig, prefix: Path, settled: Settled) -> list[str]:
    """Let the next copy take these times, or name the source files the run wrote."""
    files = set(snapshot.subject(prefix))
    touched = files ^ settled.files.keys()
    touched |= {
        name
        for name in files - touched
        if _was_written(prefix / name, settled.files[name], settled.written)
    }
    if touched:
        return sorted(map(str, touched))
    root = records(config)
    root.mkdir(parents=True, exist_ok=True)
    (root / SHARED).write_text(settled.shared, encoding="ascii")
    (root / prefix.name).write_text(str(settled.stamp), encoding="ascii")
    copies = [path for path in root.iterdir() if path.name != SHARED]
    copies.sort(key=lambda path: path.stat().st_mtime_ns, reverse=True)
    for stale in copies[config.prefix.source_times_keep :]:
        stale.unlink(missing_ok=True)
    return []
