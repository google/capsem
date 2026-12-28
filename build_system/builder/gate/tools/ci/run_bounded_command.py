"""Run one direct development command in a bounded process group.

This is deliberately separate from capsem-gate.  Gate steps use the timeout,
journal, resource, and resume contracts in ``config/gate.toml``; this wrapper
protects the focused commands developers run while diagnosing those steps.
"""

from __future__ import annotations

import argparse
import os
import signal
import subprocess
import sys
from collections.abc import Iterator, Sequence
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import Protocol, cast

from capsem_builder.gate import processgroup
from capsem_builder.gate.errors import GateError

TIMEOUT_EXIT = 124


def _repository_root() -> Path | None:
    raw_root = os.environ.get("CAPSEM_REPOSITORY_ROOT")
    if not raw_root:
        return None
    root = Path(raw_root).resolve()
    return root if (root / "config/cache.toml").is_file() else None


def _contained_environment() -> dict[str, str]:
    """Route direct language tools through the repository cache policy."""
    inherited = dict(os.environ)
    root = _repository_root()
    if root is None:
        return inherited

    from capsem_builder import gatelaunch

    selected = gatelaunch.contained_environment(root)
    gatelaunch.hold_environment(selected, root)
    return {**inherited, **selected}


class _ProcessGroup(Protocol):
    pid: int

    def poll(self) -> int | None: ...

    def wait(self, timeout: float | None = None) -> int: ...


class _ForwardedSignal(Exception):
    """Leave the wait loop while retaining the signal that interrupted it."""

    def __init__(self, signum: int) -> None:
        super().__init__(signum)
        self.signum = signum


def _positive_seconds(value: str) -> float:
    seconds = float(value)
    if seconds <= 0:
        raise argparse.ArgumentTypeError("must be greater than zero")
    return seconds


def _nonnegative_seconds(value: str) -> float:
    seconds = float(value)
    if seconds < 0:
        raise argparse.ArgumentTypeError("must be zero or greater")
    return seconds


def _terminate_tree(process: _ProcessGroup, grace_seconds: float) -> None:
    """Terminate the command group and descendant-created sessions.

    What outlives this is reported; the command's own result still stands.
    """
    policy = processgroup.StopPolicy(
        grace_seconds=max(grace_seconds, 0.001),
        poll_seconds=0.02,
    )
    try:
        processgroup.terminate(
            cast(processgroup.ForegroundProcess, process),
            policy,
        )
    except GateError as survived:
        print(f"bounded command left processes behind: {survived}", file=sys.stderr)


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "run a direct development command with closed stdin and a bounded "
            "process-group lifetime"
        )
    )
    parser.add_argument("--timeout-seconds", required=True, type=_positive_seconds)
    parser.add_argument("--grace-seconds", default=10.0, type=_nonnegative_seconds)
    parser.add_argument("--machine-lease", action="store_true",
                        help="explicitly isolate this command on the gate machine lock")
    parser.add_argument("--compiler-cache", action="store_true",
                        help="hold shared compiler-cache use for an opaque build driver")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    return parser


def run(argv: Sequence[str]) -> int:
    args = _parser().parse_args(argv)
    command = list(args.command)
    if command[:1] == ["--"]:
        command = command[1:]
    if not command:
        _parser().error("a command is required after --")

    root = _repository_root()
    requested_command = tuple(command)
    command, keyed = _keyed_clippy(command, root)
    try:
        with ExitStack() as lifetime:
            exported = lifetime.enter_context(_machine(command, root, requested=args.machine_lease))
            if root is not None:
                from capsem_builder.gate import boundedlease, cachetooling, config
                from capsem_builder.gate.lifecycle import held
                from capsem_builder.gate.proc import Runner

                settings = config.load(root)
                if args.compiler_cache or args.machine_lease or boundedlease.machine_work(requested_command, settings.locks.bounded):
                    # Only cache lifetime is shared. Routine compilation never
                    # queues on the machine lock; opaque drivers opt in.
                    cache = cachetooling.CompilerCache(settings, Runner(root))
                    lifetime.enter_context(held(cache))
            return _run(command, {**keyed, **exported}, args)
    except _MachineBusy as busy:
        print(f"bounded command never started: {busy}", file=sys.stderr)
        return busy.exit_code


def _keyed_clippy(command: list[str], root: Path | None) -> tuple[list[str], dict[str, str]]:
    """Run `cargo clippy` keyed by this checkout, as the gate does.

    The contained environment points every checkout at one shared target, where
    plain `cargo clippy` output is reused across checkouts (see clippyrun).
    """
    if root is None:
        return command, {}
    from capsem_builder.gate import clippyrun, config

    wrapper = root / config.load(root).toolchain.clippy_workspace_wrapper
    keyed = clippyrun.from_cargo_clippy(command, str(wrapper))
    return keyed if keyed is not None else (command, {})


class _MachineBusy(Exception):
    def __init__(self, reason: str, exit_code: int) -> None:
        super().__init__(reason)
        self.exit_code = exit_code


@contextmanager
def _machine(command: Sequence[str], root: Path | None, *, requested: bool) -> Iterator[dict[str, str]]:
    """Isolate deliberately selected work; routine diagnostics never queue."""
    if root is None or not requested:
        yield {}
        return
    from capsem_builder.gate import boundedlease, config

    lease = boundedlease.leased(command, root, os.environ, force=True)
    try:
        exported = lease.__enter__()
    except GateError as refused:
        raise _MachineBusy(str(refused), config.load(root).locks.bounded.wait_exit_code) from None
    try:
        yield exported
    finally:
        lease.__exit__(None, None, None)


def _run(command: Sequence[str], exported: dict[str, str], args: argparse.Namespace) -> int:
    process = subprocess.Popen(
        command,
        env={**_contained_environment(), **exported},
        stdin=subprocess.DEVNULL,
        start_new_session=True,
    )

    def interrupted(signum: int, _frame: object) -> None:
        raise _ForwardedSignal(signum)

    previous = {
        signum: signal.signal(signum, interrupted)
        for signum in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
    }
    try:
        try:
            return process.wait(timeout=args.timeout_seconds)
        except subprocess.TimeoutExpired:
            print(
                f"bounded command timed out after {args.timeout_seconds:g}s; "
                f"terminating process group {process.pid}",
                file=sys.stderr,
            )
            return TIMEOUT_EXIT
        except _ForwardedSignal as caught:
            return 128 + caught.signum
    finally:
        # A second interrupt must not cut this short: the grace bounds it.
        for signum in previous:
            signal.signal(signum, signal.SIG_IGN)
        _terminate_tree(process, args.grace_seconds)
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def main() -> int:
    return run(sys.argv[1:])


if __name__ == "__main__":
    raise SystemExit(main())
