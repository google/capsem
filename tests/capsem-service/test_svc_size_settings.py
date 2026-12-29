"""The CPU, RAM and disk settings decide what a new sandbox gets."""

import uuid

import pytest
from helpers.service import ServiceInstance, wait_exec_ready

pytestmark = pytest.mark.integration

GIB = 1024**3


def _create(client) -> str:
    created = client.post("/vms/create", {"name": f"size-{uuid.uuid4().hex[:8]}", "persistent": True}, timeout=120)
    assert wait_exec_ready(client, created["id"])
    return created["id"]


def _run(client, vm_id: str, command: str) -> list[str]:
    reply = client.post(f"/vms/{vm_id}/exec", {"command": command, "timeout_secs": 60}, timeout=90)
    assert reply.get("exit_code") == 0, reply
    return reply["stdout"]["data"].split()


def _seen(client, vm_id: str) -> tuple[int, float, float]:
    """CPUs, GiB of memory and GiB of disk, as the sandbox itself reports them."""
    cpus, memory_kib, disk = _run(
        client, vm_id, "nproc; awk '/^MemTotal:/ {print $2}' /proc/meminfo; df -B1 --output=size / | tail -1"
    )
    return int(cpus), int(memory_kib) * 1024 / GIB, int(disk) / GIB


def test_a_new_sandbox_has_the_sizes_from_the_settings_and_a_copy_keeps_its_disk() -> None:
    service = ServiceInstance()
    service.start()
    try:
        client = service.client()
        saved = client.patch("/settings/edit", {
            "vm.resources.cpu_count": 2, "vm.resources.ram_gb": 3, "vm.resources.scratch_disk_size_gb": 20,
        })
        assert saved and "error" not in saved, saved
        vm_id = _create(client)
        cpus, memory, disk = _seen(client, vm_id)
        assert cpus == 2
        assert 2.5 < memory <= 3
        assert 18 < disk <= 20
        _run(client, vm_id, "echo kept > /var/tmp/marker && sync")

        # New sandboxes are larger from here on; a copy still brings its own disk.
        client.patch("/settings/edit", {"vm.resources.scratch_disk_size_gb": 30})
        client.post(f"/vms/{vm_id}/stop", {}, timeout=90)
        source = next(vm for vm in client.get("/vms/list")["sandboxes"] if vm["id"] == vm_id)
        copy = client.post(
            "/vms/create",
            {"name": f"copy-{uuid.uuid4().hex[:8]}", "persistent": True, "from": source["name"]},
            timeout=120,
        )
        assert wait_exec_ready(client, copy["id"]), copy
        assert _run(client, copy["id"], "cat /var/tmp/marker") == ["kept"]
        assert 18 < _seen(client, copy["id"])[2] <= 20
    finally:
        service.stop()
