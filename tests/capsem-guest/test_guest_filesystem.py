"""Verify guest filesystem layout and permissions after boot."""

import shlex

import pytest
from helpers.service import exec_output_text

pytestmark = pytest.mark.guest

# What databases, editors and package managers do with temporary files.
USE_A_DELETED_FILE = """
import os
fd = os.open("/root/deleted-while-open", os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
os.write(fd, b"contents")
os.unlink("/root/deleted-while-open")
print("size", os.fstat(fd).st_size)
print("read", os.pread(fd, 100, 0))
os.write(fd, b" and more")
print("grown", os.fstat(fd).st_size, os.pread(fd, 100, 0))
os.ftruncate(fd, 3)
print("cut", os.fstat(fd).st_size, os.pread(fd, 100, 0))
"""


class TestGuestFilesystem:

    def test_rootfs_is_overlay(self, guest_env):
        """Root filesystem is mounted as an overlay."""
        client, name = guest_env
        resp = client.post(f"/vms/{name}/exec", {"command": "mount | grep ' on / ' | head -1"})
        stdout = exec_output_text(resp) if resp else ""
        assert "overlay" in stdout, f"Expected overlay rootfs, got: {stdout}"

    def test_overlay_tmpfs(self, guest_env):
        """Overlay upper is backed by tmpfs (block mode) or virtio-blk (virtiofs mode)."""
        client, name = guest_env
        resp = client.post(f"/vms/{name}/exec", {"command": "mount | grep -E 'overlay|tmpfs|/dev/vd[a-z]'"})
        stdout = exec_output_text(resp) if resp else ""
        assert "overlay" in stdout or "tmpfs" in stdout, f"Expected overlay/tmpfs mount, got: {stdout}"

    def test_workspace_exists(self, guest_env):
        """Workspace directory exists at /root."""
        client, name = guest_env
        resp = client.post(f"/vms/{name}/exec", {"command": "test -d /root && echo exists || echo missing"})
        stdout = exec_output_text(resp) if resp else ""
        assert "exists" in stdout, "Workspace dir /root not found"

    def test_bin_writable_ephemeral(self, guest_env):
        """Overlay allows ephemeral writes to system paths like /bin."""
        client, name = guest_env
        resp = client.post(f"/vms/{name}/exec", {"command": "touch /bin/test-write 2>&1; echo exit=$?"})
        stdout = exec_output_text(resp) if resp else ""
        assert "exit=0" in stdout, f"Unexpected stdout: {stdout}"

    def test_workspace_file_works_after_it_is_deleted_while_open(self, guest_env):
        """A program keeps using a workspace file it deleted, as on any Linux filesystem."""
        client, name = guest_env
        command = f"python3 -c {shlex.quote(USE_A_DELETED_FILE)} 2>&1"
        resp = client.post(f"/vms/{name}/exec", {"command": command})
        assert exec_output_text(resp).splitlines() == [
            "size 8",
            "read b'contents'",
            "grown 17 b'contents and more'",
            "cut 3 b'con'",
        ]
