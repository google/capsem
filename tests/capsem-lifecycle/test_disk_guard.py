"""A running service stops the sandbox that fills a host disk short of space.

The rule that picks the sandbox is tested in Rust, one call at a time. Nothing
showed that a running service ever applies it: with the watch never started,
every unit test still passed.
"""

import contextlib
import shutil
import time

import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB, EXEC_READY_TIMEOUT
from helpers.service import ServiceInstance, vm_name, wait_exec_ready

pytestmark = pytest.mark.integration

# More than any test machine has free, so the host counts as short of space.
SHORT_OF_SPACE = """
[settings."vm.resources.disk_reserve_gb"]
value = 1000
modified = "test"

[settings."vm.resources.disk_reserve_percent"]
value = 50
modified = "test"
"""
# 8 MiB twice a second, 320 MiB at most: growth the watch sees in any two readings.
KEEP_WRITING = (
    "nohup sh -c 'i=0; while [ $i -lt 40 ]; do "
    "dd if=/dev/urandom of=/var/tmp/fill.$i bs=1M count=8 conv=fsync 2>/dev/null; "
    "i=$((i+1)); sleep 0.5; done' >/dev/null 2>&1 &"
)


@pytest.fixture
def service():
    instance = ServiceInstance()
    instance.start()
    yield instance
    instance.stop()


def test_a_sandbox_filling_a_short_host_disk_is_stopped_and_keeps_its_files(service):
    space = shutil.disk_usage(service.tmp_dir)
    if space.free * 2 >= space.total:
        pytest.skip("the largest reserve a setting allows is half the disk, and more than half is free here")
    client = service.client()
    name = vm_name("diskfull")
    client.post("/vms/create", {"name": name, "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS, "persistent": True})
    try:
        assert wait_exec_ready(client, name, timeout=EXEC_READY_TIMEOUT)
        client.upload_file(name, "/root/kept", "still here")
        settings = service.home_dir / "settings.toml"
        before = settings.read_text() if settings.exists() else ""
        settings.write_text(before + SHORT_OF_SPACE)
        client.post(f"/vms/{name}/exec", {"command": KEEP_WRITING})

        deadline = time.monotonic() + 90
        info = {}
        while time.monotonic() < deadline:
            info = client.get(f"/vms/{name}/info")
            if info.get("status") == "Stopped":
                break
            time.sleep(0.5)
        assert info.get("status") == "Stopped", info
        assert "disk" in str(info).lower(), info

        # With room again it starts, with the files it had.
        settings.write_text(before)
        client.post(f"/vms/{name}/resume", {})
        assert wait_exec_ready(client, name, timeout=EXEC_READY_TIMEOUT)
        assert client.download_file(name, "/root/kept") == b"still here"
    finally:
        with contextlib.suppress(Exception):
            client.delete(f"/vms/{name}/delete")
