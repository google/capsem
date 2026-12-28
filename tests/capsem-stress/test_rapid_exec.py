"""Rapid sequential exec commands on a single VM."""

import contextlib
import uuid
from concurrent.futures import ThreadPoolExecutor

import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB, EXEC_READY_TIMEOUT
from helpers.service import ServiceInstance, exec_output_text, vm_session_db_path, wait_exec_ready
from helpers.session_ledger import open_session_ledger, stop_session_for_ledger_read

pytestmark = pytest.mark.stress


def test_rapid_exec_sequence():
    """Run 20 execs in rapid succession on one VM -- all should complete."""
    svc = ServiceInstance()
    svc.start()
    client = svc.client()
    name = f"rapid-exec-{uuid.uuid4().hex[:8]}"

    try:
        client.post("/vms/create", {"name": name, "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS})
        assert wait_exec_ready(client, name, timeout=EXEC_READY_TIMEOUT)

        results = []
        for i in range(20):
            resp = client.post(f"/vms/{name}/exec", {"command": f"echo seq-{i}"})
            results.append(resp)

        # All should have returned
        for i, resp in enumerate(results):
            assert resp is not None, f"Exec {i} returned None"
            assert f"seq-{i}" in exec_output_text(resp), f"Exec {i} missing output"

    finally:
        with contextlib.suppress(Exception):
            client.delete(f"/vms/{name}/delete")
        svc.stop()


def test_parallel_execs_on_one_vm_keep_their_own_output():
    """Each of 16 commands at once gets its own output and exit code, and the
    ledger records each with its own output."""
    svc = ServiceInstance()
    svc.start()
    client = svc.client()
    name = f"parallel-exec-{uuid.uuid4().hex[:8]}"

    def run(i: int):
        return svc.client().post(f"/vms/{name}/exec", {"command": f"sleep 0.2; echo out-{i}; echo err-{i} >&2; exit {i}"})

    try:
        client.post("/vms/create", {"name": name, "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS})
        assert wait_exec_ready(client, name, timeout=EXEC_READY_TIMEOUT)
        with ThreadPoolExecutor(16) as pool:
            results = list(pool.map(run, range(16)))
        for i, result in enumerate(results):
            assert exec_output_text(result) == f"out-{i}\n", result
            assert exec_output_text(result, "stderr") == f"err-{i}\n", result
            assert result["exit_code"] == i, result

        path = vm_session_db_path(svc.tmp_dir, client, name)
        stop_session_for_ledger_read(client, name, path)
        with contextlib.closing(open_session_ledger(path)) as conn:
            rows = conn.execute(
                "SELECT stdout_preview, stderr_preview, exit_code FROM exec_events WHERE command LIKE 'sleep 0.2; echo out-%'"
            ).fetchall()
        assert sorted(tuple(row) for row in rows) == sorted((f"out-{i}\n", f"err-{i}\n", i) for i in range(16))
    finally:
        with contextlib.suppress(Exception):
            client.delete(f"/vms/{name}/delete")
        svc.stop()


def test_rapid_file_io():
    """Write and read 10 files in rapid succession."""
    svc = ServiceInstance()
    svc.start()
    client = svc.client()
    name = f"rapid-io-{uuid.uuid4().hex[:8]}"

    try:
        client.post("/vms/create", {"name": name, "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS})
        assert wait_exec_ready(client, name, timeout=EXEC_READY_TIMEOUT)

        # Write 10 files
        for i in range(10):
            resp = client.upload_file(name, f"/root/file-{i}.txt", f"content-{i}")
            assert resp is not None, f"Write {i} failed"

        # Read them all back
        for i in range(10):
            resp = client.download_file(name, f"/root/file-{i}.txt")
            assert resp is not None, f"Read {i} failed"
            assert resp == f"content-{i}".encode(), f"File {i} content mismatch"

    finally:
        with contextlib.suppress(Exception):
            client.delete(f"/vms/{name}/delete")
        svc.stop()
