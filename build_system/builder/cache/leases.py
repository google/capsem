"""Process-lifetime leases for policy-owned cache generations."""

from __future__ import annotations

import atexit
import fcntl
import os
from collections.abc import Iterable, Iterator
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import TYPE_CHECKING, BinaryIO

if TYPE_CHECKING:
    from .paths import CachePaths


class CacheBusyError(ValueError):
    """A producer holds a cache stage, so nothing in it may be removed now."""


_HELD: dict[Path, BinaryIO] = {}

#: Cargo's own cache directory tag, byte for byte. Cargo writes it only into a
#: target directory it creates and `cargo clean` refuses one without it.
CARGO_LOCK_NAME = ".cargo-lock"
CARGO_CACHEDIR_TAG = (
    "Signature: 8a477f597d28d172789f06886806bc55\n"
    "# This file is a cache directory tag created by cargo.\n"
    "# For information about cache directory tags see https://bford.info/cachedir/\n"
)


def retain_path(path: Path) -> BinaryIO:
    """Hold one shared lease until explicit release or process exit.

    The lock waits out an exclusive holder: a pruner holds one only while it
    checks or removes a dead generation. A lease file the pruner unlinked
    meanwhile is a lock nobody can see, so it is retaken on the live path.
    """
    lease = path.absolute()
    existing = _HELD.get(lease)
    if existing is not None and not existing.closed:
        return existing
    while True:
        lease.parent.mkdir(parents=True, exist_ok=True)
        try:
            opened = os.open(lease, os.O_APPEND | os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
        except FileNotFoundError:
            continue  # a prune removed the empty namespace directory meanwhile
        descriptor = os.fdopen(opened, "a+b")
        try:
            fcntl.flock(descriptor, fcntl.LOCK_SH)
            if _same_file(descriptor, lease):
                break
        except BaseException:
            descriptor.close()
            raise
        descriptor.close()
    _HELD[lease] = descriptor
    return descriptor


def _same_file(descriptor: BinaryIO, path: Path) -> bool:
    try:
        current = path.lstat()
    except FileNotFoundError:
        return False
    held = os.fstat(descriptor.fileno())
    return (held.st_dev, held.st_ino) == (current.st_dev, current.st_ino)


def lease_key(template: str, name: str) -> str | None:
    """The generation key a lease file name encodes under `template`, if any."""
    prefix, suffix = template.split("{key}")
    if len(name) <= len(prefix) + len(suffix):
        return None
    if not (name.startswith(prefix) and name.endswith(suffix)):
        return None
    return name[len(prefix) : len(name) - len(suffix)]


@contextmanager
def exclusive_path(path: Path, *, wait: bool = False) -> Iterator[bool]:
    """Hold a lease exclusively while its generation is removed.

    Yields False when an owner holds it. Creating the file when it is missing
    is deliberate: an owner leases before it creates its generation, so a
    concurrent owner then waits on this inode and retakes the live path.
    """
    descriptor = os.fdopen(
        os.open(path, os.O_APPEND | os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600), "a+b"
    )
    with descriptor:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | (0 if wait else fcntl.LOCK_NB))
        except BlockingIOError:
            yield False
            return
        yield True


@contextmanager
def exclusive_paths(paths: Iterable[Path]) -> Iterator[bool]:
    """Try an entire mutation boundary, retaining every lock until return."""
    with ExitStack() as stack:
        for path in sorted(set(paths)):
            path.parent.mkdir(parents=True, exist_ok=True)
            if not stack.enter_context(exclusive_path(path)):
                yield False
                return
        yield True


def retain_generation(paths: CachePaths, stage_id: str, key: str) -> BinaryIO:
    """Hold the configured lease for one managed stage generation."""
    stage = paths.policy.stages[stage_id]
    if stage.lease_template is None:
        raise ValueError(f"cache stage {stage_id!r} has no generation lease")
    return retain_path(paths.stage(stage_id) / stage.lease_template.format(key=key))


def release_path(path: Path) -> None:
    """Release a retained path, primarily for bounded test fixtures."""
    descriptor = _HELD.pop(path.absolute(), None)
    if descriptor is not None:
        descriptor.close()


def release_all() -> None:
    """Close every process lease before interpreter resource accounting runs."""
    descriptors = tuple(_HELD.values())
    _HELD.clear()
    for descriptor in descriptors:
        descriptor.close()


def active_path(path: Path) -> bool:
    """Return whether another process holds a shared lease at this path."""
    lease = path.absolute()
    if not lease.is_file() or lease.is_symlink():
        return False
    with lease.open("rb") as descriptor:
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
        fcntl.flock(descriptor, fcntl.LOCK_UN)
    return False


def held_locks(root: Path, locks: Iterable[Path]) -> tuple[str, ...]:
    """Each lock under `root` another process holds, said with its holders.

    A held Cargo lock protects its whole stage, so an enforcement that cannot
    get under its maximum has to say which lock and whose, or it reads as a
    retention bug.
    """
    held = []
    for relative in locks:
        lock = root / relative
        if active_path(lock):
            holders = lock_holders(lock)
            held.append(
                f"{relative} held by {', '.join(holders) if holders else 'another process'}"
            )
    return tuple(held)


def lock_holders(path: Path) -> tuple[str, ...]:
    """`pid N (command)` for every flock on `path`, where the kernel lists them."""
    try:
        info = path.stat()
        identity = (os.major(info.st_dev), os.minor(info.st_dev), info.st_ino)
        table = Path("/proc/locks").read_text(encoding="utf-8")
    except OSError:
        return ()
    pids = sorted(
        {
            int(fields[4])
            for fields in (line.split() for line in table.splitlines())
            if len(fields) > 5 and fields[4].isdigit() and _lock_identity(fields[5]) == identity
        }
    )
    return tuple(f"pid {pid} ({_command(pid)})" for pid in pids)


def _lock_identity(value: str) -> tuple[int, int, int] | None:
    try:
        major, minor, inode = value.split(":")
        return int(major, 16), int(minor, 16), int(inode)
    except ValueError:
        return None


def _command(pid: int) -> str:
    try:
        raw = Path(f"/proc/{pid}/cmdline").read_bytes()
    except OSError:
        return "exited"
    return " ".join(raw.decode(errors="replace").split("\0")).strip()[:120] or "unknown"


@contextmanager
def mutation_locks(paths: CachePaths, stage_ids: Iterable[str]) -> Iterator[tuple[Path, ...]]:
    """Hold producer-owned locks through removal, including a late-starting build."""
    locked = []
    with ExitStack() as stack:
        for stage_id in sorted(set(stage_ids)):
            root = paths.stage(stage_id)
            for relative in sorted(paths.policy.stages[stage_id].mutation_locks):
                lock = root / relative
                if not lock.parent.resolve().is_relative_to(root.resolve()) or lock.is_symlink():
                    raise ValueError(f"mutation lock escapes cache stage: {lock}")
                lock.parent.mkdir(parents=True, exist_ok=True)
                if lock.name == CARGO_LOCK_NAME:
                    _tag_cargo_target(lock.parent.parent)
                descriptor = stack.enter_context(
                    os.fdopen(
                        os.open(lock, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600),
                        "a+b",
                    )
                )
                try:
                    fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError as error:
                    raise CacheBusyError(f"cache stage is busy: {lock}") from error
                locked.append(lock)
        yield tuple(locked)
        # A cold clean keeps each root for its lock inode but removes the tag
        # beside it; the root has to leave the mutation as Cargo would.
        for lock in locked:
            if lock.name == CARGO_LOCK_NAME:
                _tag_cargo_target(lock.parent.parent)


@contextmanager
def shared_use(paths: CachePaths, stage_id: str) -> Iterator[None]:
    """Hold a stage's mutation locks shared while reading from or publishing into it.

    A prune takes the same locks exclusively before removing anything, and an
    inventory taken while one is held protects the whole stage. A reader
    therefore never loses the bytes a receipt promised it between reading the
    receipt and linking them out, and a publisher never has a fresh object
    collected before the receipt naming it is written. The lock is shared, so
    readers never wait for each other; one waits only on a removal in flight.
    """
    with ExitStack() as stack:
        root = paths.stage(stage_id)
        for relative in sorted(paths.policy.stages[stage_id].mutation_locks):
            lock = root / relative
            lock.parent.mkdir(parents=True, exist_ok=True)
            descriptor = stack.enter_context(
                os.fdopen(
                    os.open(lock, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600),
                    "a+b",
                )
            )
            fcntl.flock(descriptor, fcntl.LOCK_SH)
        yield


def _tag_cargo_target(root: Path) -> None:
    """Tag `<root>`, which holding `<root>/<profile>/.cargo-lock` created before
    Cargo could: untagged, cargo-llvm-cov's clean aborted and instrumented
    binaries from earlier checkouts were counted as uncovered code."""
    tag = root / "CACHEDIR.TAG"
    if tag.is_symlink():
        raise ValueError(f"Cargo cache tag is a symlink: {tag}")
    if not tag.exists():
        tag.write_text(CARGO_CACHEDIR_TAG, encoding="utf-8")


atexit.register(release_all)
