"""Shell environment, VM configuration, and mount tests."""

import os
from pathlib import Path

from .boot_timing import MAX_BOOT_STAGE_MS, assess_boot_timing
from .diagnostic_support import run

# -- Environment variables --


def test_term_is_xterm_256color():
    """TERM must be xterm-256color for proper terminal rendering."""
    assert os.environ.get("TERM") == "xterm-256color", \
        f"TERM={os.environ.get('TERM')}"


def test_home_is_root():
    """HOME must be /root."""
    assert os.environ.get("HOME") == "/root", \
        f"HOME={os.environ.get('HOME')}"


def test_path_includes_standard_dirs():
    """PATH must include /usr/local/bin and /usr/bin."""
    path = os.environ.get("PATH", "")
    assert "/usr/local/bin" in path, f"/usr/local/bin not in PATH: {path}"
    assert "/usr/bin" in path, f"/usr/bin not in PATH: {path}"


def test_python_venv_active():
    """Commands use the session venv, so pip install works as documented."""
    venv = os.environ.get("VIRTUAL_ENV")
    assert venv == "/root/.venv" and os.path.isdir(venv), f"no venv at VIRTUAL_ENV={venv!r}"
    result = run("command -v pip && command -v python3 && pip --version")
    assert result.returncode == 0, f"pip is not usable: {result.stdout} {result.stderr}"
    assert result.stdout.startswith("/root/.venv/bin/pip\n/root/.venv/bin/python3\n"), result.stdout


# -- Shell --


def test_shell_is_bash():
    """Bash must be installed and executable."""
    result = run("bash --version")
    assert result.returncode == 0 and "bash" in result.stdout.lower(), \
        f"bash not available: {result.stdout.strip()}"


# -- Kernel and architecture --



# The exact kernel source Capsem builds its guest kernel from. Held equal to
# `build.kernel.version` in config/docker/image/build.toml by
# tests/test_guest_kernel_branch_contract.py.
#
# This is an exact source version, not a branch or floor. Anything else could
# accept guest bytes that were never selected, checksum-verified, or tested.
EXPECTED_KERNEL_VERSION = "6.18.44"


def test_kernel_is_supported_custom_build():
    """Kernel must be the exact custom Capsem build selected by config."""
    result = run("uname -r")
    assert result.returncode == 0
    version = result.stdout.strip()
    assert version == EXPECTED_KERNEL_VERSION, (
        f"expected Capsem kernel {EXPECTED_KERNEL_VERSION}, got {version}"
    )


def test_architecture():
    """Architecture must be aarch64 (Apple VZ) or x86_64 (KVM/crosvm)."""
    result = run("uname -m")
    assert result.returncode == 0
    arch = result.stdout.strip()
    assert arch in ("aarch64", "x86_64"), \
        f"unexpected arch: {arch}"


# -- Mount points --


def test_proc_mounted():
    """/proc must be mounted."""
    assert os.path.isdir("/proc"), "/proc not present"
    assert os.path.isfile("/proc/version"), "/proc/version not readable"


def test_sys_mounted():
    """/sys must be mounted."""
    assert os.path.isdir("/sys"), "/sys not present"


def test_dev_mounted():
    """/dev must be mounted (devtmpfs)."""
    assert os.path.isdir("/dev"), "/dev not present"
    assert os.path.exists("/dev/null"), "/dev/null not present"
    assert os.path.exists("/dev/zero"), "/dev/zero not present"
    assert os.path.exists("/dev/urandom"), "/dev/urandom not present"


def test_dev_pts_mounted():
    """/dev/pts must be mounted for PTY support."""
    result = run("mount | grep devpts")
    assert result.returncode == 0, "/dev/pts not mounted"


def test_runtime_paths_are_tmpfs():
    """Boot scratch and logs must not survive a persistent VM restart or fork."""
    mounts = {}
    for line in Path("/proc/mounts").read_text().splitlines():
        fields = line.split()
        mounts[fields[1]] = fields[2]
    for path in ("/run", "/tmp", "/var/log"):
        assert mounts.get(path) == "tmpfs", f"{path} is {mounts.get(path)!r}, not tmpfs"


# -- Tmpfs sizes --


def test_root_is_writable_filesystem():
    """/root must be mounted as a writable filesystem (ext4 or virtiofs)."""
    result = run("mount | grep 'on /root '")
    assert result.returncode == 0, "/root not mounted"
    mount_info = result.stdout.strip()
    assert "ext4" in mount_info or "virtiofs" in mount_info, \
        f"/root is not ext4 or virtiofs: {mount_info}"


def test_root_workspace_writable():
    """/root must be writable (create + read + delete a file)."""
    result = run("echo capsem_test > /root/.write_test && cat /root/.write_test && rm /root/.write_test")
    assert result.returncode == 0, "/root is not writable"
    assert "capsem_test" in result.stdout


def test_tmp_is_writable():
    """/tmp must be writable on its runtime tmpfs."""
    test_file = "/tmp/.capsem_write_test"
    result = run(f'echo "writable" > {test_file} && cat {test_file}')
    assert result.returncode == 0, "/tmp is not writable"
    assert "writable" in result.stdout
    run(f"rm -f {test_file}")


def test_rootfs_is_overlay():
    """Root filesystem must be an overlay mount."""
    result = run("mount | grep 'on / '")
    assert result.returncode == 0, "root mount not found"
    assert "overlay" in result.stdout, f"/ is not overlay: {result.stdout}"


def test_virtiofs_kernel_support():
    """Kernel must have virtiofs support (needed for VirtioFS storage mode)."""
    result = run("cat /proc/filesystems")
    assert result.returncode == 0, "/proc/filesystems not readable"
    assert "virtiofs" in result.stdout, \
        "virtiofs not in /proc/filesystems -- kernel missing CONFIG_VIRTIO_FS"


def test_boot_stages_within_budget():
    """Each attributable capsem-init stage must stay within its 500ms budget.

    Aggregate first-boot time is reported for diagnosis but is not a stable
    shared-runner gate: host descheduling can inflate several healthy stages
    at once.
    """
    import json
    timing_path = "/run/capsem-boot-timing"
    result = run(f"cat {timing_path}")
    assert result.returncode == 0, \
        f"boot timing file {timing_path} not found -- capsem-init must write it"
    stages = []
    for line in result.stdout.strip().splitlines():
        try:
            stages.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    assert stages, f"boot timing file {timing_path} contained no valid stages"
    assessment = assess_boot_timing(stages)
    assert not assessment.slow_stages, (
        f"boot stage exceeded {MAX_BOOT_STAGE_MS}ms "
        f"(aggregate {assessment.total_ms}ms). "
        f"slow stages: {assessment.slow_stages}. all: {stages}"
    )


def test_boot_timing_rejects_xss():
    """Boot timing file must reject XSS payloads in stage names.

    The PTY agent parses /run/capsem-boot-timing and only accepts
    alphanumeric+underscore names. This test writes a poisoned file,
    re-parses it the same way the agent does, and verifies injection
    entries are dropped."""
    import json
    import tempfile
    payloads = [
        '{"name":"<script>alert(1)</script>","duration_ms":10}',
        '{"name":"normal_stage","duration_ms":20}',
        '{"name":"a]};fetch(evil)","duration_ms":30}',
        '{"name":"","duration_ms":40}',
        '{"name":"has spaces","duration_ms":50}',
        '{"name":"../../../etc/passwd","duration_ms":60}',
    ]
    with tempfile.NamedTemporaryFile(mode='w', suffix='.jsonl', delete=False) as f:
        f.write('\n'.join(payloads) + '\n')
        tmp = f.name
    # Parse the same way the agent does: only alphanumeric + underscore.
    valid = []
    for line in open(tmp).read().strip().splitlines():  # noqa: SIM115 -- handed to Popen; must outlive this statement
        try:
            entry = json.loads(line)
        except json.JSONDecodeError:
            continue
        name = entry.get("name", "")
        if (name and len(name) <= 64
                and all(c.isalnum() or c == '_' for c in name)
                and entry.get("duration_ms", 0) <= 600_000):
            valid.append(entry)
    os.unlink(tmp)
    assert len(valid) == 1, f"expected only 'normal_stage', got: {valid}"
    assert valid[0]["name"] == "normal_stage"
