"""Reads that miss the host page cache are served several at a time.

The KVM block device answered each read before looking at the next one. On data
the host had not cached, 64 readers in the guest were as slow as one.
"""

import os
import sys
from pathlib import Path

import pytest
from helpers.service import exec_output_text, vm_session_dir

pytestmark = [
    pytest.mark.isolation,
    pytest.mark.skipif(sys.platform != "linux", reason="the KVM block device is Linux only"),
]

FILE_MIB = 64
READERS = 16
WRITE = f"""python3 - <<'PY'
import os
fd = os.open("/var/tmp/cold", os.O_CREAT | os.O_WRONLY | os.O_TRUNC)
for index in range({FILE_MIB} * 256):
    os.write(fd, index.to_bytes(8, "little") * 512)
os.fsync(fd)
print("written")
PY"""
# Direct reads skip the guest's cache. Every page holds its own index, so a
# reply that reached the wrong request shows up as wrong data.
READ = f"""python3 - <<'PY'
import mmap, os
pages, readers = {FILE_MIB} * 256, {READERS}
children = []
for reader in range(readers):
    child = os.fork()
    if child == 0:
        fd = os.open("/var/tmp/cold", os.O_RDONLY | os.O_DIRECT)
        buffer = mmap.mmap(-1, 4096)
        for step in range(reader, pages, readers):
            page = step * 4099 % pages
            wanted = page.to_bytes(8, "little") * 512
            if os.preadv(fd, [buffer], page * 4096) != 4096 or buffer[:] != wanted:
                os._exit(1)
        os._exit(0)
    children.append(child)
failed = sum(os.waitpid(child, 0)[1] != 0 for child in children)
print("readers with wrong data:", failed)
PY"""


def _forget(path: Path) -> None:
    descriptor = os.open(path, os.O_RDONLY)
    try:
        os.fsync(descriptor)
        os.posix_fadvise(descriptor, 0, 0, os.POSIX_FADV_DONTNEED)
    finally:
        os.close(descriptor)


def _disk_threads(disk: Path) -> int:
    """Disk threads of the one process that has this VM's disk open."""
    for process in Path("/proc").glob("[0-9]*"):
        try:
            if any(link.resolve() == disk for link in (process / "fd").iterdir()):
                names = [(task / "comm").read_text().strip() for task in (process / "task").iterdir()]
                return names.count("virtio-blk-io")
        except OSError:
            continue  # another user's process, or one that just ended
    raise AssertionError(f"no process has {disk} open")


def test_uncached_guest_reads_overlap_on_the_host(multi_vm_env):
    client, vm, _, tmp_dir = multi_vm_env

    def run(command: str) -> str:
        body = {"command": command, "timeout_secs": 60}
        return exec_output_text(client.post(f"/vms/{vm}/exec", body, timeout=65))

    disk = next(vm_session_dir(tmp_dir, client, vm).rglob("rootfs.img")).resolve()
    assert "written" in run(WRITE)
    _forget(disk)

    assert "readers with wrong data: 0" in run(READ)
    # Threads start only when every other one is busy.
    assert _disk_threads(disk) > READERS // 2
