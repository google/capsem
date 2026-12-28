"""Focused diagnostics run freely; machine isolation is an explicit option.

Real launcher subprocesses use tool shims and an isolated kernel lock.
Native compiler-cache behavior is proven by test_compiler_cache_lifetime.
"""

from __future__ import annotations

import contextlib
import json
import os
import stat
import subprocess
import sys
import textwrap
import time
from collections.abc import Iterator
from pathlib import Path

import pytest
from capsem_builder.gate import config as gate_config

ROOT = Path(__file__).resolve().parents[3]
BOUNDED = ROOT / "build_system/scripts/ci/run-bounded-command.py"
CONFIG = gate_config.load(ROOT)
LOCK = CONFIG.locks.gate
LEASE = CONFIG.locks.bounded
HOLDER = "capsem-gate focus-test"

HOLD_IT = """
    import fcntl, os, sys, time
    fd = os.open(sys.argv[1], os.O_RDWR | os.O_CREAT, 0o644)
    fcntl.flock(fd, fcntl.LOCK_EX)
    print("held", flush=True)
    time.sleep(float(sys.argv[2]))
"""

FAKE_CARGO = """\
#!/bin/sh
echo "cargo ran: $*"
if [ -n "$FAKE_CARGO_RECORD" ]; then cat "$FAKE_CARGO_RECORD"; fi
if [ -n "$FAKE_CARGO_ENV" ]; then env; fi
"""


def _home_path(home: Path, configured: str) -> Path:
    assert configured.startswith("~/"), "the machine lock must stay user-scoped"
    return home / configured[2:]


def _environment(tmp_path: Path, **extra: str) -> dict[str, str]:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    for name, body in (("cargo", FAKE_CARGO), (CONFIG.toolchain.compiler_cache_command, "#!/bin/sh\nexit 0\n")):
        tool = bin_dir / name
        tool.write_text(body, encoding="utf-8")
        tool.chmod(tool.stat().st_mode | stat.S_IXUSR)
    inherited = {name: value for name, value in os.environ.items() if name != LOCK.run_marker}
    return {
        **inherited,
        "HOME": str(tmp_path),
        "CAPSEM_CACHE_AUTHORITY": str(tmp_path),
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        **extra,
    }


@contextlib.contextmanager
def _bounded(
    tmp_path: Path, *command: str, machine_lease: bool = True,
    environment: dict[str, str] | None = None, **extra: str,
) -> Iterator[subprocess.Popen[str]]:
    """The real launcher around `command`; killed and drained on the way out."""
    with subprocess.Popen(
        [sys.executable, str(BOUNDED), "--timeout-seconds", "30",
         *(["--machine-lease"] if machine_lease else []), "--", *command],
        env=_environment(tmp_path, **{**(environment or {}), **extra}),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    ) as process:
        try:
            yield process
        finally:
            process.kill()


@contextlib.contextmanager
def _gate_holds_the_machine(tmp_path: Path) -> Iterator[None]:
    """A separate process that has the lock, and says who it is, until exit."""
    lockfile = _home_path(tmp_path, LOCK.path)
    lockfile.parent.mkdir(parents=True, exist_ok=True)
    with subprocess.Popen(
        [sys.executable, "-c", textwrap.dedent(HOLD_IT), str(lockfile), "60"],
        stdout=subprocess.PIPE,
        text=True,
    ) as holder:
        try:
            assert holder.stdout is not None
            assert holder.stdout.readline().strip() == "held"
            _home_path(tmp_path, LOCK.holder_record).write_text(
                json.dumps(
                    {"pid": holder.pid, "purpose": HOLDER, "started": time.time(), "host": "here"}
                ),
                encoding="utf-8",
            )
            yield
        finally:
            holder.kill()


def _finished_within(process: subprocess.Popen[str], seconds: float) -> bool:
    try:
        process.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        return False
    return True


@pytest.mark.parametrize("subcommand", ["build", "test"])
def test_focused_cargo_does_not_wait_for_the_machine_lock(tmp_path: Path, subcommand: str) -> None:
    with (_gate_holds_the_machine(tmp_path),
          _bounded(tmp_path, "cargo", subcommand, machine_lease=False) as free):
        assert _finished_within(free, 25), "routine focused work must not wait for a machine-wide gate"
        out, err = free.communicate()
    assert free.returncode == 0, err
    assert f"cargo ran: {subcommand}" in out
    assert "waiting:" not in err


def test_cargo_waits_for_a_running_gate_and_says_who_it_waits_for(tmp_path: Path) -> None:
    with _bounded(tmp_path, "cargo", "test", "-p", "capsem-core") as waiting:
        with _gate_holds_the_machine(tmp_path):
            assert not _finished_within(waiting, LOCK.report_after_seconds + 3), (
                "cargo ran while a gate held the machine"
            )
        out, err = waiting.communicate(timeout=20)
    assert waiting.returncode == 0, err
    assert "cargo ran: test -p capsem-core" in out
    assert HOLDER in err, "contention must name the holder, on stderr"
    assert "waiting" not in out, "a queue notice must never enter the command's stdout"


def test_explicit_machine_lease_covers_an_opaque_compiler_driver(tmp_path: Path) -> None:
    driver = "import subprocess; subprocess.run(['cargo', 'build'], check=True)"
    with contextlib.ExitStack() as holding:
        holding.enter_context(_gate_holds_the_machine(tmp_path))
        with _bounded(tmp_path, sys.executable, "-c", driver) as waiting:
            assert not _finished_within(waiting, LOCK.report_after_seconds + 3), (
                "explicit lease was ignored because Python hid the Cargo child"
            )
            holding.close()
            out, err = waiting.communicate(timeout=20)
    assert waiting.returncode == 0, err
    assert "cargo ran: build" in out
    assert HOLDER in err


def test_a_running_cargo_is_named_to_whoever_arrives_next(tmp_path: Path) -> None:
    record = _home_path(tmp_path, LOCK.holder_record)
    with _bounded(tmp_path, "cargo", "check", FAKE_CARGO_RECORD=str(record)) as done:
        out, err = done.communicate(timeout=30)
    assert done.returncode == 0, err
    seen = json.loads(out.split("\n", 1)[1])
    assert "cargo check" in seen["purpose"]
    assert not record.exists(), "the holder record must not outlive the command"


def test_a_command_without_explicit_isolation_never_queues(tmp_path: Path) -> None:
    with (
        _gate_holds_the_machine(tmp_path),
        _bounded(tmp_path, sys.executable, "-c", "print('ran')", machine_lease=False) as free,
    ):
        assert _finished_within(free, 20)
        assert free.returncode == 0


def test_cargo_subcommands_that_neither_compile_nor_write_never_queue(tmp_path: Path) -> None:
    assert LEASE.exempt_subcommands, "the exemption list is empty, so `cargo fmt` queues"
    with _gate_holds_the_machine(tmp_path):
        for subcommand in LEASE.exempt_subcommands:
            with _bounded(tmp_path, "cargo", subcommand, machine_lease=False) as free:
                assert _finished_within(free, 20), f"`cargo {subcommand}` queued behind a gate"
                assert free.returncode == 0


def test_a_wrapper_or_assignment_does_not_hide_cargo(tmp_path: Path) -> None:
    with (
        _gate_holds_the_machine(tmp_path),
        _bounded(tmp_path, "env", "RUST_LOG=debug", "cargo", "+nightly", "build") as hidden,
    ):
        assert not _finished_within(hidden, LOCK.report_after_seconds + 3)


def test_direct_cargo_enforces_its_cache_contract_inside_the_machine_lease(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from capsem_builder.gate import boundedlease

    enforced: list[tuple[Path, tuple[str, ...]]] = []
    monkeypatch.setattr(
        boundedlease,
        "_enforce_cargo_cache",
        lambda root, command, **_: enforced.append((root, tuple(command))),
    )
    monkeypatch.setenv("HOME", str(tmp_path))

    command = ("cargo", "test", "-p", "capsem-core")
    with boundedlease.leased(command, ROOT, {}):
        assert enforced == [(ROOT, command)]
    # After as well as before: the compile itself is what grows the target,
    # and a bound checked only on the way in leaves it above its maximum for
    # every worktree that arrives next.
    assert enforced == [(ROOT, command), (ROOT, command)]


def test_only_the_check_before_the_command_refuses(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """After the command, its own exit status is the answer; a bound that
    cannot be restored is reported and refused by the next compile instead."""
    from capsem_builder.cache.enforcement import EnforcementResult
    from capsem_builder.gate import boundedlease
    from capsem_builder.gate.errors import GateError

    stuck = EnforcementResult(
        cache_id="cargo",
        before_size_bytes=2,
        after_size_bytes=2,
        pruned=False,
        reclaim_bytes=0,
        action_count=0,
        violations=("cargo remains 2 bytes above max size 1",),
    )
    monkeypatch.setattr(boundedlease, "enforce_repository", lambda *_, **__: stuck)
    with pytest.raises(GateError, match="above max size"):
        boundedlease._enforce_cargo_cache(ROOT, ("cargo", "build"))
    boundedlease._enforce_cargo_cache(ROOT, ("cargo", "build"), refuse=False)
    assert "above its contract after the command" in capsys.readouterr().err


def test_a_cache_another_build_is_using_does_not_fail_the_command(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str], tmp_path: Path
) -> None:
    """A focused Cargo run takes no machine lock, so it can hold Cargo's own
    lock while a leased command wants to prune: that is not an error in either."""
    from capsem_builder.cache import leases
    from capsem_builder.cache.paths import CachePaths
    from capsem_builder.gate import boundedlease

    class PrivatePaths(CachePaths):
        def stage(self, stage_id: str) -> Path:
            return tmp_path / stage_id

    paths = PrivatePaths.model_construct(policy=boundedlease.load_policy(ROOT))

    def prune_while_a_build_runs(*_args: object, **_kwargs: object) -> None:
        with leases.mutation_locks(paths, ["cargo"]), leases.mutation_locks(paths, ["cargo"]):
            pytest.fail("two holders of one Cargo lock")

    monkeypatch.setattr(boundedlease, "enforce_repository", prune_while_a_build_runs)
    boundedlease._enforce_cargo_cache(ROOT, ("cargo", "build"))
    boundedlease._enforce_cargo_cache(ROOT, ("cargo", "build"), refuse=False)
    assert capsys.readouterr().err.count("in use by another build") == 2


def test_zero_byte_expiry_does_not_claim_cargo_exceeded_its_limit() -> None:
    from capsem_builder.cache.enforcement import EnforcementResult
    from capsem_builder.gate.boundedlease import _maintenance_notice

    result = EnforcementResult(
        cache_id="cargo",
        before_size_bytes=100,
        after_size_bytes=100,
        pruned=True,
        reclaim_bytes=0,
        action_count=17,
        violations=(),
    )
    assert _maintenance_notice(result) == "Cargo cache maintenance applied 17 prune actions; owned usage 100 -> 100 bytes"


def test_cargo_in_an_argument_is_not_cargo_in_command_position(tmp_path: Path) -> None:
    with (
        _gate_holds_the_machine(tmp_path),
        _bounded(tmp_path, sys.executable, "-c", "print('ran')", "cargo", "build", machine_lease=False) as free,
    ):
        assert _finished_within(free, 20)


def test_cargo_inside_a_gate_run_does_not_wait_for_its_own_parent(tmp_path: Path) -> None:
    inside_a_run = {LOCK.run_marker: "capsem-gate candidate"}
    with (
        _gate_holds_the_machine(tmp_path),
        _bounded(tmp_path, "cargo", "build", environment=inside_a_run) as inside,
    ):
        assert _finished_within(inside, 20), "a gate's own cargo deadlocked on its parent's lock"
        assert inside.returncode == 0


def test_the_child_is_told_it_is_inside_a_run(tmp_path: Path) -> None:
    """Or a `capsem-gate` the child starts waits two hours for its own parent."""
    with _bounded(tmp_path, "cargo", "run", FAKE_CARGO_ENV="1") as told:
        out, err = told.communicate(timeout=30)
    assert told.returncode == 0, err
    assert f"{LOCK.run_marker}=" in out


def test_a_wait_that_runs_out_is_not_mistaken_for_the_commands_own_failure(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from capsem_builder.gate import boundedlease
    from capsem_builder.gate.tools.ci import run_bounded_command

    impatient = CONFIG.model_copy(
        update={
            "locks": CONFIG.locks.model_copy(
                update={
                    "gate": LOCK.model_copy(
                        update={"wait_timeout_seconds": 0.2, "poll_interval_seconds": 0.01}
                    )
                }
            )
        }
    )
    monkeypatch.setattr(boundedlease.gate_config, "load", lambda _root: impatient)
    monkeypatch.setattr(run_bounded_command, "_repository_root", lambda: ROOT)
    # A gate run exports its marker; setenv alone would leave it set.
    monkeypatch.delenv(LOCK.run_marker, raising=False)
    for name, value in _environment(tmp_path).items():
        monkeypatch.setenv(name, value)
    with _gate_holds_the_machine(tmp_path):
        code = run_bounded_command.run(["--timeout-seconds", "30", "--machine-lease", "--", "cargo", "build"])
    assert code == LEASE.wait_exit_code
    assert code != run_bounded_command.TIMEOUT_EXIT
