"""A sandbox whose activity recorder dies gets another, and nothing runs unrecorded."""

import contextlib
import sqlite3
import time
from collections.abc import Iterator

import psutil
import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB, EXEC_READY_TIMEOUT
from helpers.mock_server import start_mock_server, stop_process
from helpers.service import (
    ServiceInstance,
    exec_output_text,
    vm_name,
    vm_session_db_path,
    wait_exec_ready,
)

pytestmark = pytest.mark.recovery

# Far above a healthy replacement; it only ends a run that is already broken.
RECOVERY_TIMEOUT = 60


@pytest.fixture
def service() -> Iterator[ServiceInstance]:
    instance = ServiceInstance()
    instance.start()
    yield instance
    instance.stop()


@pytest.fixture
def upstream() -> Iterator[str]:
    process, ready = start_mock_server()
    yield ready["base_url"]
    stop_process(process)


def _recorders(service: ServiceInstance, vm_id: str) -> list[psutil.Process]:
    assert service.proc is not None
    found = []
    for child in psutil.Process(service.proc.pid).children():
        with contextlib.suppress(psutil.NoSuchProcess):
            if child.name() == "capsem-ledger" and any(
                vm_id in argument for argument in child.cmdline()
            ):
                found.append(child)
    return found


def _exec(client, vm_id: str, command: str) -> dict:
    return client.post(f"/vms/{vm_id}/exec", {"command": command, "timeout_secs": 20})


def _exec_until_recorded(client, vm_id: str, command: str) -> str:
    """A refusal is fine while there is no recorder; staying refused is not."""
    deadline = time.monotonic() + RECOVERY_TIMEOUT
    while (result := _exec(client, vm_id, command)).get("exit_code") != 0:
        assert time.monotonic() < deadline, result
        time.sleep(0.1)
    return exec_output_text(result)


def _create(client) -> str:
    request = {
        "name": vm_name("recorder"),
        "persistent": True,
        "ram_mb": DEFAULT_RAM_MB,
        "cpus": DEFAULT_CPUS,
    }
    vm_id = client.post("/vms/create", request)["id"]
    assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
    return vm_id


def test_a_sandbox_gets_a_new_recorder_and_keeps_its_record(
    service: ServiceInstance, upstream: str
) -> None:
    client = service.client()
    vm_id = _create(client)
    fetch = f"curl -sf -o /dev/null --max-time 15 {upstream}/tiny"
    assert _exec(client, vm_id, f"{fetch} && echo marker-before")["exit_code"] == 0

    for round_number in range(2):
        (recorder,) = _recorders(service, vm_id)
        recorder.kill()
        psutil.wait_procs([recorder], timeout=RECOVERY_TIMEOUT)

        marker = f"marker-after-{round_number}"
        assert marker in _exec_until_recorded(client, vm_id, f"echo {marker}")
        # The network has its own channel to the recorder.
        _exec_until_recorded(client, vm_id, fetch)
        assert len(_recorders(service, vm_id)) == 1

    assert client.get(f"/vms/{vm_id}/status")["status"] == "Running"
    database = vm_session_db_path(service.tmp_dir, client, vm_id)
    assert client.post(f"/vms/{vm_id}/stop", {}, timeout=RECOVERY_TIMEOUT)["success"]
    with contextlib.closing(
        sqlite3.connect(f"file:{database}?mode=ro", uri=True)
    ) as ledger:
        commands = [row[0] for row in ledger.execute("SELECT command FROM exec_events")]
        requests = ledger.execute("SELECT count(*) FROM net_events").fetchone()[0]
    for marker in ("marker-before", "marker-after-0", "marker-after-1"):
        assert any(marker in command for command in commands), (marker, commands)
    assert requests >= 3


def test_a_recorder_that_was_stuck_for_a_while_does_not_end_the_sandbox(
    service: ServiceInstance,
) -> None:
    """A slow disk can hold one record longer than its sender waits."""
    client = service.client()
    vm_id = _create(client)
    (recorder,) = _recorders(service, vm_id)

    recorder.suspend()
    try:
        # Returns once the sandbox gave up on the record.
        refused = _exec(client, vm_id, "echo unrecorded")
    finally:
        with contextlib.suppress(psutil.NoSuchProcess):
            recorder.resume()

    assert refused.get("exit_code") != 0, refused
    assert "recorded" in _exec_until_recorded(client, vm_id, "echo recorded")
    assert client.get(f"/vms/{vm_id}/status")["status"] == "Running"
