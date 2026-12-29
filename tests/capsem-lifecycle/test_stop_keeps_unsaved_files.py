"""A stop waits for a saved sandbox to write out what it still holds in memory.

Linux keeps recent writes in memory and saves them later. A stop that cuts that
short returns success and loses the end of the file, so each way to stop is
checked against a file whose contents were still mostly unsaved.
"""

import uuid

import pytest
from helpers.constants import DEFAULT_CPUS
from helpers.service import ServiceInstance, wait_exec_ready

pytestmark = pytest.mark.integration

RAM_MB = 4096
FILE_MB = 2000
# Let the guest hold the whole file in memory instead of saving it as it goes.
HOLD_WRITES = "sysctl -qw vm.dirty_background_ratio=80 vm.dirty_ratio=90 vm.dirty_expire_centisecs=60000"
WRITE = (
    f"{HOLD_WRITES} && head -c 50M /dev/urandom > /var/tmp/seed && "
    f"for i in $(seq {FILE_MB // 50}); do cat /var/tmp/seed; done > /var/tmp/big && "
    "awk '/^Dirty:/ {print $2}' /proc/meminfo && sha256sum < /var/tmp/big"
)


def _run(client, vm_id: str, command: str) -> list[str]:
    reply = client.post(f"/vms/{vm_id}/exec", {"command": command, "timeout_secs": 150}, timeout=170)
    assert reply.get("exit_code") == 0, reply
    return reply["stdout"]["data"].split("\n")


@pytest.mark.parametrize("how", ["sandbox", "service"])
def test_a_stop_saves_everything_a_kept_sandbox_wrote(how: str) -> None:
    service = ServiceInstance()
    service.start()
    try:
        client = service.client()
        created = client.post(
            "/vms/create",
            {"name": f"unsaved-{uuid.uuid4().hex[:8]}", "ram_mb": RAM_MB, "cpus": DEFAULT_CPUS, "persistent": True},
            timeout=120,
        )
        vm_id = created["id"]
        assert wait_exec_ready(client, vm_id)
        dirty_kib, written = _run(client, vm_id, WRITE)[:2]
        assert int(dirty_kib) > FILE_MB * 1024 // 2, f"only {dirty_kib} KiB was unsaved; the stop has nothing to lose"

        if how == "sandbox":
            assert client.post(f"/vms/{vm_id}/stop", {}, timeout=120) == {"success": True, "persistent": True}
        else:
            service.stop(cleanup=False)
            service.start()
            client = service.client()

        resumed = client.post(f"/vms/{vm_id}/resume", {}, timeout=120)
        assert wait_exec_ready(client, resumed["id"])
        assert _run(client, resumed["id"], "sha256sum < /var/tmp/big")[0] == written, "the stop lost part of the file"
    finally:
        service.stop()
