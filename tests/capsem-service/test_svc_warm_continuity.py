"""Warm suspend must not cost a busy guest its running programs.

The other warm regressions suspend an idle guest. These suspend one doing
workspace and block I/O, fail the checkpoint after its devices have stopped,
edit the workspace from the host meanwhile, and kill the VM owner midway.
"""

import base64
import os
import signal
import threading
import time

import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB, EXEC_READY_TIMEOUT
from helpers.service import exec_output_text, vm_name, vm_session_dir, wait_exec_ready

pytestmark = pytest.mark.integration

CYCLES = 6

# Holds one file open across every suspend while creating, renaming and
# removing others. Any error ends the program, so a stalled count is a failure.
LOAD = r"""
import os, sys, traceback
kind, root = sys.argv[1:]
directory = os.path.join(root, "load-" + kind)
os.makedirs(directory, exist_ok=True)
held = os.open(os.path.join(directory, "held"), os.O_RDWR | os.O_CREAT)
beat = os.open("/run/beat-" + kind, os.O_RDWR | os.O_CREAT)
count = 0
try:
    while True:
        count += 1
        record, offset = b"%016d" % count, (count % 64) * 4096
        os.pwrite(held, record, offset)
        os.fsync(held)
        os.posix_fadvise(held, 0, 0, os.POSIX_FADV_DONTNEED)
        assert os.pread(held, 16, offset) == record
        path = os.path.join(directory, "t%d" % (count % 7))
        open(path, "w").write("x")
        os.rename(path, path + ".r")
        os.unlink(path + ".r")
        os.listdir(directory)
        os.pwrite(beat, record, 0)
except BaseException:
    open("/run/error-" + kind, "w").write(traceback.format_exc())
"""
LOADS = {"fs1": "/root", "fs2": "/root", "fs3": "/root", "blk": "/var"}


def _exec(client, vm_id, command):
    result = client.post(f"/vms/{vm_id}/exec", {"command": command, "timeout_secs": 20})
    assert result.get("exit_code") == 0, result
    return exec_output_text(result)


@pytest.fixture
def vm_id(client):
    created = client.post(
        "/vms/create",
        {"name": vm_name("warm"), "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS, "persistent": True},
    )
    vm_id = created["id"]
    try:
        assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
        if "pause" not in client.get(f"/vms/{vm_id}/status")["available_actions"]:
            pytest.skip("this platform does not offer warm suspend (#378)")
        yield vm_id
    finally:
        client.delete(f"/vms/{vm_id}/delete")


@pytest.fixture
def session(service_env, client, vm_id):
    return vm_session_dir(service_env.tmp_dir, client, vm_id)


@pytest.fixture
def busy(client, vm_id):
    program = base64.b64encode(LOAD.encode()).decode()
    starts = " ".join(
        f"(setsid python3 /run/load.py {kind} {root} >/dev/null 2>&1 </dev/null &);" for kind, root in LOADS.items()
    )
    _exec(client, vm_id, f"echo {program} | base64 -d > /run/load.py; {starts} sleep 1")
    _assert_progress(client, vm_id)


def _beats(client, vm_id):
    return [int(value) for value in _exec(client, vm_id, "for f in /run/beat-*; do cat $f; echo; done").split()]


def _assert_progress(client, vm_id):
    before = _beats(client, vm_id)
    assert len(before) == len(LOADS), before
    time.sleep(2)
    after = _beats(client, vm_id)
    errors = _exec(client, vm_id, "cat /run/error-* 2>/dev/null || true")
    assert not errors and all(new > old for old, new in zip(before, after, strict=True)), (before, after, errors)


def _suspend(client, vm_id):
    result = client.post(f"/vms/{vm_id}/pause", {}, timeout=60)
    assert result == {"success": True}, result


def _resume(client, vm_id):
    result = client.post(f"/vms/{vm_id}/resume", {}, timeout=60)
    assert result.get("id") == vm_id, result


def test_busy_guest_survives_repeated_suspend(client, vm_id, busy):
    boot = _exec(client, vm_id, "cat /proc/sys/kernel/random/boot_id")
    for cycle in range(CYCLES):
        time.sleep(0.05 * cycle)
        _suspend(client, vm_id)
        _resume(client, vm_id)
        _assert_progress(client, vm_id)
        assert abs(int(_exec(client, vm_id, "date +%s")) - time.time()) < 15
    assert _exec(client, vm_id, "cat /proc/sys/kernel/random/boot_id") == boot


def test_checkpoint_failure_after_devices_stop_leaves_the_guest_running(client, vm_id, session, busy):
    pid = client.get(f"/vms/{vm_id}/info")["pid"]
    checkpoint = session / "owner" / "checkpoint.vzsave"
    for _ in range(2):
        # The owner clears the old checkpoint first and publishes the new one
        # last. Taking the name in between fails only the final step.
        checkpoint.write_bytes(b"")
        stop = threading.Event()

        def occupy(stop=stop):
            while not stop.is_set():
                try:
                    checkpoint.mkdir()
                    break
                except FileExistsError:
                    continue

        thread = threading.Thread(target=occupy)
        thread.start()
        try:
            result = client.post(f"/vms/{vm_id}/pause", {}, timeout=60)
        finally:
            stop.set()
            thread.join()
        assert "session remains running" in result.get("error", ""), result
        assert "rename checkpoint" in result["error"], result
        checkpoint.rmdir()
        assert client.get(f"/vms/{vm_id}/info")["pid"] == pid
        _assert_progress(client, vm_id)
    _suspend(client, vm_id)
    _resume(client, vm_id)
    _assert_progress(client, vm_id)


def test_host_edits_while_suspended_are_visible_after_resume(client, vm_id, session):
    _exec(client, vm_id, "cd /root && mkdir moved && touch moved/child && echo old | tee replaced removed kept; cat replaced removed kept")
    _suspend(client, vm_id)
    workspace = session / "guest" / "workspace"
    (workspace / "temporary").write_text("new\n")
    (workspace / "temporary").rename(workspace / "replaced")
    (workspace / "removed").unlink()
    (workspace / "moved").rename(workspace / "elsewhere")
    (workspace / "added").write_text("added\n")
    _resume(client, vm_id)
    # Existing names must open at once. Removed ones may linger for the guest's
    # one-second name cache, as they do when the host edits a running session.
    assert _exec(client, vm_id, "cd /root && cat replaced kept added").split() == ["new", "old", "added"]
    time.sleep(1.5)
    names = _exec(client, vm_id, "cd /root && ls -d removed moved elsewhere/child 2>/dev/null || true")
    assert names.split() == ["elsewhere/child"]


def test_killing_a_running_owner_keeps_the_session_startable(client, vm_id):
    _exec(client, vm_id, "echo durable > /root/durable; sync")
    os.kill(client.get(f"/vms/{vm_id}/info")["pid"], signal.SIGKILL)
    deadline = time.monotonic() + 20
    while (status := client.get(f"/vms/{vm_id}/status"))["status"] == "Running" and time.monotonic() < deadline:
        time.sleep(0.05)
    assert status["status"] == "Stopped", status
    client.post("/purge", {})
    _resume(client, vm_id)
    assert _exec(client, vm_id, "cat /root/durable").split() == ["durable"]


def test_a_workload_cannot_print_its_own_session_defunct(client, vm_id):
    panic = "Kernel panic - not syncing: Attempted to kill init!"
    _exec(client, vm_id, f"echo durable > /root/durable; sync; echo '{panic}' > /dev/console")
    deadline = time.monotonic() + 20
    while panic not in str(client.get(f"/vms/{vm_id}/logs")) and time.monotonic() < deadline:
        time.sleep(0.1)
    assert panic in str(client.get(f"/vms/{vm_id}/logs"))
    client.post(f"/vms/{vm_id}/stop", {}, timeout=60)
    client.post("/purge", {})
    _resume(client, vm_id)
    assert _exec(client, vm_id, "cat /root/durable").split() == ["durable"]


@pytest.mark.parametrize("phase", ["suspend", "resume"])
def test_owner_killed_midway_never_corrupts_the_session(client, vm_id, busy, phase):
    _exec(client, vm_id, "echo durable | tee /root/durable /var/durable; sync")
    if phase == "resume":
        _suspend(client, vm_id)
    done = threading.Event()

    def kill():
        while not done.is_set():
            pid = client.get(f"/vms/{vm_id}/status").get("pid")
            if pid:
                time.sleep(0.15)
                os.kill(pid, signal.SIGKILL)
                return

    thread = threading.Thread(target=kill)
    thread.start()
    action = {"suspend": "pause", "resume": "resume"}[phase]
    try:
        client.post(f"/vms/{vm_id}/{action}", {}, timeout=60)
    finally:
        done.set()
        thread.join()
    for _ in range(3):
        result = client.post(f"/vms/{vm_id}/resume", {}, timeout=60)
        if result.get("id") == vm_id:
            break
        time.sleep(1)
    status = client.get(f"/vms/{vm_id}/status")
    assert status["status"] == "Running", (result, status)
    assert _exec(client, vm_id, "cat /root/durable /var/durable").split() == ["durable", "durable"]
    assert not _exec(client, vm_id, "dmesg | grep -i 'ext4.*error\\|corrupt' || true")
