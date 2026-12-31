"""Reads that miss the host page cache are served several at a time.

The KVM block device answered each read before looking at the next one. On data
the host had not cached, 64 readers in the guest were as slow as one. The
shared workspace had the same limit, and there one slow read also held up every
other request on the share.
"""

import os
import sys
from pathlib import Path

import pytest
from helpers.service import exec_output_text, vm_session_dir

pytestmark = [
    pytest.mark.isolation,
    pytest.mark.skipif(sys.platform != "linux", reason="the KVM devices are Linux only"),
]

FILE_MIB = 64
READERS = 16
# (file in the guest, what holds its data on the host, the threads that read it)
DISK = ("/var/tmp/cold", "rootfs.img", "virtio-blk-io")
WORKSPACE = ("/root/cold", "workspace/cold", "virtio-fs-read")
WRITE = f"""python3 - <<'PY'
import os
fd = os.open("COLD", os.O_CREAT | os.O_WRONLY | os.O_TRUNC)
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
        fd = os.open("COLD", os.O_RDONLY | os.O_DIRECT)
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


def _threads(name: str, disk: Path) -> int:
    """Threads called `name` of the one process that has this VM's disk open."""
    for process in Path("/proc").glob("[0-9]*"):
        try:
            if any(link.resolve() == disk for link in (process / "fd").iterdir()):
                names = [(task / "comm").read_text().strip() for task in (process / "task").iterdir()]
                return names.count(name)
        except OSError:
            continue  # another user's process, or one that just ended
    raise AssertionError(f"no process has {disk} open")


@pytest.mark.parametrize("path, backing, threads", [DISK, WORKSPACE], ids=["disk", "workspace"])
def test_uncached_guest_reads_overlap_on_the_host(multi_vm_env, path, backing, threads):
    client, vm, _, tmp_dir = multi_vm_env

    def run(command: str) -> str:
        body = {"command": command, "timeout_secs": 60}
        return exec_output_text(client.post(f"/vms/{vm}/exec", body, timeout=65))

    session = vm_session_dir(tmp_dir, client, vm)
    assert "written" in run(WRITE.replace("COLD", path))
    _forget(next(session.rglob(backing)))

    assert "readers with wrong data: 0" in run(READ.replace("COLD", path))
    # Threads start only when every other one is busy.
    disk = next(session.rglob("rootfs.img")).resolve()
    assert _threads(threads, disk) > READERS // 2
