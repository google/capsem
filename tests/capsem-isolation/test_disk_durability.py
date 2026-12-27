"""A guest `fsync` returns only once the data is on the host disk.

The KVM block device writes into the host page cache but did not offer a flush,
so Linux in the guest took the disk for write-through and never asked for one.
A host crash could then lose data the guest was told was safe.
"""

import ctypes
import os
import sys
from pathlib import Path

import pytest
from helpers.service import exec_output_text, vm_session_dir

pytestmark = [
    pytest.mark.isolation,
    pytest.mark.skipif(sys.platform != "linux", reason="cachestat and the KVM block device are Linux only"),
]

SYS_CACHESTAT = 451  # same number on x86_64 and arm64, Linux 6.5+
WRITTEN_MIB = 64
WRITE_AND_SYNC = f"""python3 - <<'PY'
import os
fd = os.open("/var/tmp/durable", os.O_CREAT | os.O_WRONLY | os.O_TRUNC)
block = os.urandom(1 << 20)
for _ in range({WRITTEN_MIB}):
    os.write(fd, block)
os.fsync(fd)
print("synced", open("/sys/block/vdb/queue/write_cache").read().strip())
PY"""


def _unsaved_mib(path: Path) -> float:
    """Dirty and in-writeback host pages of one file, from cachestat(2)."""
    span = (ctypes.c_uint64 * 2)(0, 0)
    counts = (ctypes.c_uint64 * 5)()  # cached, dirty, writeback, evicted, recently evicted
    libc = ctypes.CDLL(None, use_errno=True)
    descriptor = os.open(path, os.O_RDONLY)
    try:
        if libc.syscall(SYS_CACHESTAT, descriptor, span, counts, 0) != 0:
            error = ctypes.get_errno()
            raise OSError(error, os.strerror(error))
    finally:
        os.close(descriptor)
    return (counts[1] + counts[2]) * os.sysconf("SC_PAGE_SIZE") / (1 << 20)


def test_guest_fsync_leaves_nothing_unsaved_on_the_host(multi_vm_env):
    client, vm, _, tmp_dir = multi_vm_env
    disk = next(vm_session_dir(tmp_dir, client, vm).rglob("rootfs.img"))
    response = client.post(f"/vms/{vm}/exec", {"command": WRITE_AND_SYNC, "timeout_secs": 60}, timeout=65)
    unsaved = _unsaved_mib(disk)
    assert "synced write back" in exec_output_text(response), response
    # The guest keeps running, so allow what its journal and logs add meanwhile.
    assert unsaved < WRITTEN_MIB / 8, f"{unsaved:.0f} MiB still only in host memory after fsync"
