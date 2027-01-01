"""A terminal entering a container that dies must not keep it from ending.

runc 1.1.5 waits for the terminal of the process it puts in the container. When
the container is killed first, that terminal never comes, and runc never reaps
its child, whose process namespace, and so the container, cannot end.
"""

import os
import signal
import time

import pytest

from tests.fixtures.oci.test_launch_config import launcher
from tests.fixtures.oci.test_launch_exec import encoded, workload_config

__all__ = ["launcher"]
ARGV = ["--process", "/proc/self/fd/9", "workload"]


def runtime(tmp_path, body):
    """A stand-in for runc; `$entered` is the file it says it entered in."""
    script = tmp_path / "runc"
    script.write_text('#!/bin/sh\nentered="$4"\necho $$ > "' + str(tmp_path / "started") + '"\n' + body)
    script.chmod(0o755)
    return [str(script), *ARGV]


def test_a_terminal_that_never_enters_is_given_up(launcher, tmp_path):
    began = time.monotonic()
    assert launcher.enter_terminal(runtime(tmp_path, "exec sleep 60\n"), timeout=0.3) == 128 + signal.SIGKILL
    assert 0.3 <= time.monotonic() - began < 30
    with pytest.raises(ProcessLookupError):
        os.kill(int((tmp_path / "started").read_text()), 0)


def test_a_terminal_that_entered_stays_for_as_long_as_it_likes(launcher, tmp_path):
    body = '[ "$3" = --pid-file ] && [ "$5" = workload ] || exit 9\necho 7 > "$entered"\nsleep 1\nexit 3\n'
    assert launcher.enter_terminal(runtime(tmp_path, body), timeout=0.5) == 3


def test_a_refused_entry_keeps_its_exit_code(launcher, tmp_path):
    began = time.monotonic()
    assert launcher.enter_terminal(runtime(tmp_path, "exit 255\n"), timeout=60) == 255
    assert time.monotonic() - began < 30


def test_an_exec_with_a_terminal_is_bounded_too(launcher, tmp_path, monkeypatch):
    bundle = tmp_path / "bundle"
    bundle.mkdir()
    (bundle / "config.json").write_text(launcher.json.dumps(workload_config(launcher)))
    monkeypatch.setattr(launcher, "workload_bundle", lambda: bundle)
    monkeypatch.setattr(launcher.os, "execvp", lambda *_: pytest.fail("runc was left on its own"))
    entered = []
    monkeypatch.setattr(launcher, "enter_terminal", lambda argv, **options: entered.append((argv, options)) or 5)
    with pytest.raises(SystemExit) as ended:
        launcher.exec_workload(encoded({"argv": ["sh"], "tty": True}))
    (argv, options), = entered
    descriptor = int(argv[argv.index("--process") + 1].rsplit("/", 1)[1])
    assert ended.value.code == 5 and options["pass_fds"] == (descriptor,)
