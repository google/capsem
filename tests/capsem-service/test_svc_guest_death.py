"""A sandbox whose guest dies must say so, and one whose helpers die must heal.

The guest can end without the host asking: its kernel panics, or the agent the
host talks to is killed. The sandbox used to stay "Running" with a vCPU spinning
while every command timed out, and the reason was only in the console log.
"""

import base64
import contextlib
import os
import signal
import time

import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB, EXEC_READY_TIMEOUT
from helpers.service import exec_output_text, vm_name, wait_exec_ready

pytestmark = pytest.mark.integration

# Overwrite the code PID 1 runs, so that its next instruction is illegal.
PANIC = """
import os
code = [line.split()[0] for line in open("/proc/1/maps") if "r-xp" in line and "[" not in line]
memory = os.open("/proc/1/mem", os.O_RDWR)
for start, end in (tuple(int(x, 16) for x in span.split("-")) for span in code):
    os.pwrite(memory, b"\\x0f\\x0b" * ((end - start) // 2), start)
"""


@pytest.fixture
def vm_id(client):
    created = client.post(
        "/vms/create",
        {"name": vm_name("death"), "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS, "persistent": True},
    )
    vm_id = created["id"]
    try:
        assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
        yield vm_id
    finally:
        with contextlib.suppress(Exception):
            client.delete(f"/vms/{vm_id}/delete")


def _exec(client, vm_id, command):
    return exec_output_text(client.post(f"/vms/{vm_id}/exec", {"command": command, "timeout_secs": 30}, timeout=45))


def _status(client, vm_id):
    return client.get(f"/vms/{vm_id}/status")


def _wait_until(ready, message, timeout=30):
    deadline = time.monotonic() + timeout
    while not (result := ready()):
        assert time.monotonic() < deadline, message
        time.sleep(0.2)
    return result


def _wait_stopped(client, vm_id):
    """The stop shows first; the reason follows once the VM's files are settled."""

    def stopped():
        status = _status(client, vm_id)
        return status if status["status"] == "Stopped" and status.get("last_error") else None

    return _wait_until(stopped, "the dead sandbox is not listed as stopped with a reason")


@pytest.mark.parametrize("death", ["kernel", "agent"])
def test_a_dead_guest_ends_the_sandbox_and_says_why(client, vm_id, death):
    _exec(client, vm_id, "echo kept > /root/kept && sync")
    if death == "kernel":
        program = base64.b64encode(PANIC.encode()).decode()
        kill = f"echo {program} | base64 -d | python3 -"
        cause = "Attempted to kill init"
    else:
        kill = "kill -9 $(cat /run/capsem-pty-agent.lock)"
        cause = "the Capsem agent died (status 137)"
    _exec(client, vm_id, f"(sleep 1; {kill}) >/dev/null 2>&1 & echo started")

    status = _wait_stopped(client, vm_id)

    assert "the VM ended unexpectedly" in status["last_error"], status
    # The cause is the last thing the guest wrote: none of it may be lost.
    assert cause in client.get(f"/vms/{vm_id}/logs")["serial_logs"]

    # What was saved survives, and the sandbox starts again.
    assert client.post(f"/vms/{vm_id}/resume", {}, timeout=60).get("id") == vm_id
    assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
    assert _exec(client, vm_id, "cat /root/kept").strip() == "kept"


def test_a_killed_vm_owner_is_named_as_the_reason(client, vm_id):
    os.kill(_status(client, vm_id)["pid"], signal.SIGKILL)
    status = _wait_stopped(client, vm_id)
    assert status["last_error"].splitlines()[-1] == "the VM owner was killed (signal: 9 (SIGKILL))"


@pytest.mark.parametrize("proxy", ["capsem-net-proxy", "capsem-dns-proxy"])
def test_a_killed_guest_proxy_comes_back(client, vm_id, proxy):
    port = {"capsem-net-proxy": 10443, "capsem-dns-proxy": 1053}[proxy]
    before = _exec(client, vm_id, f"pgrep -x -f /run/{proxy}").split()
    assert before, "the proxy is not running to begin with"
    _exec(client, vm_id, f"kill -9 {before[0]}")

    def replaced():
        now = _exec(client, vm_id, f"pgrep -x -f /run/{proxy}; ss -ltn | grep -c ':{port} '").split()
        return len(now) == 2 and now[0] != before[0] and now[1] == "1"

    _wait_until(replaced, f"{proxy} was not started again")


def test_a_killed_command_recorder_comes_back_with_what_it_missed(client, vm_id):
    """Without auditd the kernel has nobody to hand a command's record to."""
    before = _exec(client, vm_id, "pidof auditd").split()
    assert len(before) == 1, before
    gone = f"kill -9 {before[0]}; while [ -e /proc/{before[0]} ]; do :; done"
    _exec(client, vm_id, f"{gone}; for n in $(seq 20); do /bin/echo recorded-while-down; done")

    def replaced():
        now = _exec(client, vm_id, "pidof auditd; auditctl -s | grep -x \"pid $(pidof auditd)\"").split()
        return len(now) == 3 and now[0] != before[0]

    _wait_until(replaced, "auditd was not started again")
    # The quotes matter: auditd writes an argument that holds one in hexadecimal,
    # so this search, a recorded command too, never finds itself.
    search = """grep -c 'a0="/bin/echo" a1="recorded-while-down"' /var/log/audit/audit.log"""
    _wait_until(
        lambda: _exec(client, vm_id, search).strip() == "20",
        "the commands that ran without auditd were not all recorded",
    )
    assert "enabled 2" in _exec(client, vm_id, "auditctl -s"), "the audit rules are no longer locked"


def test_a_sandbox_resolves_its_own_name(client, vm_id):
    name = _exec(client, vm_id, "hostname").strip()
    assert name.startswith("death-")
    assert _exec(client, vm_id, "getent hosts $(hostname)").split() == ["127.0.0.1", name]


def test_a_command_is_not_copied_into_the_agent_log(client, vm_id):
    """A command line can hold a secret; the ledger is where it is recorded."""
    marker = "token-5f1c"
    _exec(client, vm_id, f"echo {marker} >/dev/null")
    log = "/proc/$(cat /run/capsem-pty-agent.lock)/fd/2"
    entries, copies = _exec(client, vm_id, f"grep -c 'exec.*done' {log}; grep -c {marker} {log}").split()
    assert int(entries) > 0, "the agent log was not read"
    assert copies == "0"


def test_guest_time_never_goes_backwards(client, vm_id):
    """The host's clock message carries whole seconds and arrives every 10 s."""
    program = (
        "import time\n"
        "last, worst, end = time.time(), 0, time.monotonic() + 22\n"
        "while time.monotonic() < end:\n"
        "    now = time.time()\n"
        "    worst, last = min(worst, now - last), now\n"
        "    time.sleep(0.001)\n"
        "print(worst)\n"
    )
    encoded = base64.b64encode(program.encode()).decode()
    assert float(_exec(client, vm_id, f"echo {encoded} | base64 -d | python3 -")) == 0
