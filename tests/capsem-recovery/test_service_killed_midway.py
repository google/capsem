"""A service killed in the middle of an operation leaves every kept sandbox startable, with its files."""

import contextlib
import os
import signal
import socket
import threading
import time
from collections.abc import Iterator
from pathlib import Path

import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB, EXEC_READY_TIMEOUT
from helpers.service import ServiceInstance, exec_output_text, vm_name, wait_exec_ready

pytestmark = pytest.mark.recovery

# Far above a healthy save or restore; it only ends a run that is already broken.
STEP_TIMEOUT = 60


@pytest.fixture
def service() -> Iterator[ServiceInstance]:
    instance = ServiceInstance()
    instance.start()
    yield instance
    instance.stop()


def _exec(client, vm_id: str, command: str) -> str:
    result = client.post(f"/vms/{vm_id}/exec", {"command": command, "timeout_secs": 20})
    assert result.get("exit_code") == 0, result
    return exec_output_text(result)


def _create(service: ServiceInstance, *, persistent: bool = True) -> str:
    client = service.client()
    request = {"ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS, "persistent": persistent}
    if persistent:
        request["name"] = vm_name("killed")
    vm_id = client.post("/vms/create", request)["id"]
    assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
    return vm_id


def _resume(client, vm_id: str) -> None:
    result = client.post(f"/vms/{vm_id}/resume", {}, timeout=STEP_TIMEOUT)
    assert result.get("id") == vm_id, result
    assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)


def _kill_service_when(
    service: ServiceInstance, request: str, reached, body: dict | None = None
) -> None:
    """Send `request` and kill the service with SIGKILL the moment `reached()` is true."""

    def send() -> None:
        # The service dies before it answers.
        with contextlib.suppress(Exception):
            service.client().post(request, body or {}, timeout=STEP_TIMEOUT)

    sender = threading.Thread(target=send)
    sender.start()
    deadline = time.monotonic() + STEP_TIMEOUT
    while not reached():
        assert time.monotonic() < deadline, (
            f"{request} never reached the step to interrupt"
        )
    assert service.proc is not None
    service.proc.kill()
    service.proc.wait()
    sender.join()


def _marker(service: ServiceInstance, vm_id: str) -> Path:
    return (
        service.tmp_dir / "persistent" / vm_id / "owner" / "checkpoint.vzsave.complete"
    )


def _require_suspend(client, vm_id: str) -> None:
    if "pause" not in client.get(f"/vms/{vm_id}/status")["available_actions"]:
        pytest.skip("this platform does not offer warm suspend (#378)")


def test_service_killed_as_a_suspend_completes_keeps_later_work(
    service: ServiceInstance,
) -> None:
    """The finished save must be used now or never: used later, it would undo work done since."""
    vm_id = _create(service)
    _require_suspend(service.client(), vm_id)
    _exec(
        service.client(),
        vm_id,
        "echo before > /var/before; echo program > /run/program; sync",
    )

    _kill_service_when(service, f"/vms/{vm_id}/pause", _marker(service, vm_id).exists)
    service.start()
    client = service.client()

    assert client.get(f"/vms/{vm_id}/status")["status"] == "Suspended"
    _resume(client, vm_id)
    assert _exec(client, vm_id, "cat /var/before /run/program").split() == [
        "before",
        "program",
    ]

    _exec(client, vm_id, "echo after > /var/after; sync")
    assert client.post(f"/vms/{vm_id}/stop", {}, timeout=STEP_TIMEOUT)["success"]
    assert client.get(f"/vms/{vm_id}/status")["status"] == "Stopped"
    _resume(client, vm_id)
    assert _exec(client, vm_id, "cat /var/before /var/after").split() == [
        "before",
        "after",
    ]


def test_service_killed_during_a_resume_leaves_the_sandbox_startable(
    service: ServiceInstance,
) -> None:
    vm_id = _create(service)
    client = service.client()
    _require_suspend(client, vm_id)
    _exec(client, vm_id, "echo before > /var/before; sync")
    assert client.post(f"/vms/{vm_id}/pause", {}, timeout=STEP_TIMEOUT) == {
        "success": True
    }
    marker = _marker(service, vm_id)
    assert marker.exists()

    _kill_service_when(service, f"/vms/{vm_id}/resume", lambda: not marker.exists())
    service.start()
    client = service.client()

    _resume(client, vm_id)
    assert _exec(client, vm_id, "cat /var/before").split() == ["before"]


def test_service_killed_during_a_fork_leaves_only_the_original(
    service: ServiceInstance,
) -> None:
    vm_id = _create(service)
    _exec(service.client(), vm_id, "echo before > /root/before; sync")
    saved = service.tmp_dir / "persistent"

    def directories() -> list[str]:
        return sorted(path.name for path in saved.iterdir())

    assert directories() == [vm_id]
    _kill_service_when(
        service,
        f"/vms/{vm_id}/fork",
        lambda: len(directories()) == 2,
        {"name": vm_name("fork")},
    )
    service.start()
    client = service.client()

    assert directories() == [vm_id]
    assert [vm["id"] for vm in client.get("/vms/list")["sandboxes"]] == [vm_id]
    _resume(client, vm_id)
    assert _exec(client, vm_id, "cat /root/before").split() == ["before"]


def test_a_killed_service_keeps_only_the_evidence_of_a_temporary_sandbox(
    service: ServiceInstance,
) -> None:
    vm_id = _create(service, persistent=False)
    assert service.proc is not None
    service.proc.kill()
    service.proc.wait()
    service.start()

    assert service.client().get("/vms/list")["sandboxes"] == []
    left = [path.name for path in (service.tmp_dir / "sessions").glob(f"{vm_id}*")]
    assert len(left) == 1 and left[0].startswith(f"{vm_id}-failed-"), left
    # Evidence expires: see cull_failed_sessions.


def test_deleting_a_sandbox_saved_while_it_ran_removes_its_files(
    service: ServiceInstance,
) -> None:
    client = service.client()
    vm_id = _create(service, persistent=False)
    assert client.post(f"/vms/{vm_id}/save", {"name": vm_name("saved")})["success"]

    assert client.delete(f"/vms/{vm_id}/delete")["success"]

    left = [
        str(path)
        for root in ("sessions", "persistent")
        for path in (service.tmp_dir / root).glob(f"{vm_id}*")
    ]
    assert left == []


def test_a_sandbox_saved_while_it_ran_says_why_it_crashed(
    service: ServiceInstance,
) -> None:
    client = service.client()
    vm_id = _create(service, persistent=False)
    assert client.post(f"/vms/{vm_id}/save", {"name": vm_name("saved")})["success"]
    _exec(client, vm_id, "echo kept > /root/kept; sync")

    os.kill(client.get(f"/vms/{vm_id}/info")["pid"], signal.SIGKILL)
    deadline = time.monotonic() + STEP_TIMEOUT
    while (info := client.get(f"/vms/{vm_id}/info"))[
        "status"
    ] == "Running" or not info.get("last_error"):
        assert time.monotonic() < deadline, info
        time.sleep(0.05)

    _resume(client, vm_id)
    assert _exec(client, vm_id, "cat /root/kept").split() == ["kept"]


def test_a_suspended_sandbox_runs_every_command_after_a_service_restart(
    service: ServiceInstance,
) -> None:
    """The guest remembers the requests it served; a new service must not reuse their ids."""
    vm_id = _create(service)
    _require_suspend(service.client(), vm_id)
    for _ in range(3):
        _exec(service.client(), vm_id, "true")
    assert service.client().post(f"/vms/{vm_id}/pause", {}, timeout=STEP_TIMEOUT)[
        "success"
    ]

    assert service.proc is not None
    service.proc.terminate()
    service.proc.wait(timeout=STEP_TIMEOUT)
    service.start()
    client = service.client()
    assert (
        client.post(f"/vms/{vm_id}/resume", {}, timeout=STEP_TIMEOUT).get("id") == vm_id
    )

    for step in range(5):
        _exec(client, vm_id, f"echo {step} >> /root/ran")
    assert _exec(client, vm_id, "cat /root/ran").split() == ["0", "1", "2", "3", "4"]


def test_a_new_service_hides_the_killed_gateway_before_it_answers(
    service: ServiceInstance,
) -> None:
    """A client that reached the service would take the dead gateway's port for its own."""
    service.client().get("/vms/list")  # Its gateway has written its files.
    port_file = service.tmp_dir / "gateway.port"
    assert service.proc is not None
    service.proc.kill()
    service.proc.wait()
    # Only a killed gateway leaves its files, and only the new one may replace them.
    port_file.write_text("1")

    starter = threading.Thread(target=service.start)
    starter.start()
    try:
        deadline = time.monotonic() + STEP_TIMEOUT
        while True:
            with socket.socket(socket.AF_UNIX) as probe:
                try:
                    probe.connect(str(service.uds_path))
                    break
                except OSError:
                    assert time.monotonic() < deadline, "the service never answered"
                    time.sleep(0.001)
        assert not port_file.exists() or port_file.read_text() != "1"
    finally:
        starter.join()
