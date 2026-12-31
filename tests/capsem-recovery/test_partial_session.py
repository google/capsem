"""Verify service handles partial session directories from failed boots."""

import uuid

import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB, EXEC_READY_TIMEOUT
from helpers.service import ServiceInstance, vm_name, wait_exec_ready

pytestmark = pytest.mark.recovery


def test_partial_session_dir_handled():
    """Incomplete session dir (no session.db) from failed boot doesn't crash service."""
    svc = ServiceInstance()

    # Create an incomplete session directory (as if boot failed mid-setup)
    sessions_dir = svc.tmp_dir / "sessions"
    sessions_dir.mkdir(parents=True, exist_ok=True)
    partial_dir = sessions_dir / f"partial-{uuid.uuid4().hex[:8]}"
    partial_dir.mkdir()
    # Write a workspace dir but no session.db
    (partial_dir / "workspace").mkdir()

    svc.start()

    try:
        client = svc.client()
        resp = client.get("/vms/list")
        assert resp is not None, "Service should start despite partial session dir"
    finally:
        svc.stop()


def test_empty_session_dir_handled():
    """Empty session dir doesn't prevent service startup."""
    svc = ServiceInstance()

    sessions_dir = svc.tmp_dir / "sessions"
    sessions_dir.mkdir(parents=True, exist_ok=True)
    empty_dir = sessions_dir / f"empty-{uuid.uuid4().hex[:8]}"
    empty_dir.mkdir()

    svc.start()

    try:
        client = svc.client()
        resp = client.get("/vms/list")
        assert resp is not None
    finally:
        svc.stop()


def test_a_damaged_session_record_is_named_and_the_files_are_kept():
    """A sandbox whose event database is damaged says so instead of naming an internal step."""
    svc = ServiceInstance()
    svc.start()
    try:
        client = svc.client()
        vm_id = client.post(
            "/vms/create",
            {
                "name": vm_name("damaged"),
                "ram_mb": DEFAULT_RAM_MB,
                "cpus": DEFAULT_CPUS,
                "persistent": True,
            },
        )["id"]
        assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
        assert client.post(f"/vms/{vm_id}/stop", {}, timeout=60)["success"]
        session = svc.tmp_dir / "persistent" / vm_id
        database = session / "session.db"
        database.write_bytes(database.read_bytes()[:1000])

        refused = client.post(f"/vms/{vm_id}/resume", {}, timeout=60)

        assert "session.db" in refused["error"], refused
        assert client.get(f"/vms/{vm_id}/status")["status"] == "Stopped"
        assert (session / "system" / "rootfs.img").exists()
    finally:
        svc.stop()
