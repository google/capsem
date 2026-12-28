"""Direct-command timeouts must cross child-created process sessions."""

from __future__ import annotations

import contextlib
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
BOUNDED = ROOT / "build_system/scripts/ci/run-bounded-command.py"
SYSTEM_PYTHON = Path("/usr/bin/python3")


def _alive(pid: int) -> bool:
    # Seatbelt refuses execution of macOS's privileged ps binary. Signal zero
    # checks this test's own child without requiring that executable.
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def test_timeout_reaps_a_descendant_that_created_a_new_session(tmp_path: Path) -> None:
    child_pid = tmp_path / "detached-child"
    child = "import time; time.sleep(300)"
    leader = (
        "import subprocess,sys,time; "
        f"child=subprocess.Popen([sys.executable,'-c',{child!r}],start_new_session=True); "
        "open(sys.argv[1],'w').write(str(child.pid)); time.sleep(300)"
    )

    pid: int | None = None
    try:
        result = subprocess.run(
            [
                str(SYSTEM_PYTHON),
                str(BOUNDED),
                "--timeout-seconds",
                "5",
                "--grace-seconds",
                "0.2",
                "--",
                sys.executable,
                "-c",
                leader,
                str(child_pid),
            ],
            check=False,
            capture_output=True,
            text=True,
            timeout=10,
        )
        assert result.returncode == 124, result.stderr
        assert child_pid.is_file(), f"child never started:\n{result.stdout}\n{result.stderr}"
        pid = int(child_pid.read_text())
        assert not _alive(pid)
    finally:
        if pid is None and child_pid.exists():
            pid = int(child_pid.read_text())
        if pid is not None and _alive(pid):
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)


def _sudo_works() -> bool:
    try:
        return (
            subprocess.run(
                ["sudo", "-n", "true"], stdin=subprocess.DEVNULL, capture_output=True, timeout=10
            ).returncode
            == 0
        )
    except (OSError, subprocess.TimeoutExpired):
        return False


@pytest.mark.skipif(
    sys.platform != "linux" or os.geteuid() == 0 or not _sudo_works(),
    reason="needs an unprivileged Linux user with passwordless sudo",
)
@pytest.mark.parametrize("interrupted", [False, True], ids=["timeout", "interrupt"])
@pytest.mark.parametrize("ignores_term", [False, True], ids=["ordinary", "stubborn"])
def test_a_command_run_by_root_does_not_stop_the_cleanup(
    tmp_path: Path, interrupted: bool, ignores_term: bool
) -> None:
    """sudo passes SIGTERM on; what ignores it is named, as nothing here may kill it."""
    pids = tmp_path / "pids"
    # sudo passes the signal to its direct child only.
    root = "sh -c \"trap '' TERM; sleep 6; true\"" if ignores_term else "sleep 6"
    script = (
        f'setsid sudo -n {root} & setsid sleep 30 & echo $! > {pids}.new; '
        f"sleep 0.5; mv {pids}.new {pids}; wait"
    )
    runner = subprocess.Popen(
        [
            sys.executable, str(BOUNDED), "--timeout-seconds", "30" if interrupted else "2",
            "--grace-seconds", "0.3", "--", "sh", "-c", script,
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        if interrupted:
            deadline = time.monotonic() + 10
            while not pids.exists() and time.monotonic() < deadline:
                time.sleep(0.02)
            runner.terminate()
        _, stderr = runner.communicate(timeout=20)
    finally:
        runner.kill()
        runner.wait()
    ordinary = int(pids.read_text())
    try:
        assert runner.returncode == (128 + signal.SIGTERM if interrupted else 124), stderr
        assert "Traceback" not in stderr
        assert stderr.count("not permitted to stop") == int(ignores_term), stderr
        assert ("sleep 6" in stderr) is ignores_term
        assert not _alive(ordinary)
    finally:
        if _alive(ordinary):
            os.kill(ordinary, signal.SIGKILL)
