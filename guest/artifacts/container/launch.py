"""Run one verified OCI image from host-owned controls on a read-only share.

The image's blobs come from the host's read-only image share, never from the
workspace: the guest can write the workspace, and cannot write the share.
"""

import contextlib
import ctypes
import errno
import fcntl
import hashlib
import json
import os
import re
import runpy
import shlex
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import termios
import time
import tty
import uuid
from pathlib import Path

# Load sibling controller modules directly without a writable import cache.
_console = runpy.run_path(str(Path(__file__).with_name("runtime_console.py")))
FrameReader, encode_input, encode_output, encode_resize = (
    _console[name] for name in ("FrameReader", "encode_input", "encode_output", "encode_resize")
)
_pty = runpy.run_path(str(Path(__file__).with_name("runtime_pty.py")))
RuntimeConsole, Console = (_pty[name] for name in ("RuntimeConsole", "Console"))
_terminal = runpy.run_path(str(Path(__file__).with_name("runtime_terminal.py")))
Relay, relay, enter_terminal = (_terminal[name] for name in ("Relay", "relay", "enter"))
_workspace = runpy.run_path(str(Path(__file__).with_name("runtime_workspace.py")))
_home = runpy.run_path(str(Path(__file__).with_name("runtime_home.py")))
_limits = runpy.run_path(str(Path(__file__).with_name("runtime_limits.py")))
checked_id_map, shm_bytes, checked_resources = (_limits[name] for name in ("checked_id_map", "shm_bytes", "checked_resources"))
_preparation = runpy.run_path(str(Path(__file__).with_name("runtime_preparation.py")))
_safe_mount_point = _workspace["safe_mount_point"]

RUNTIME = Path("/var/tmp/capsem-container")
HOSTNAME = "container"
# The VM workspace seen through the workload's id map. Outside RUNTIME, which
# is removed recursively on exit and must never reach into the workspace.
WORKSPACE_VIEW = Path("/var/tmp/capsem-workspace")
# An image's VOLUMEs: on the VM's ext4 system overlay, so they die with an
# ephemeral VM and persist with a named one. Outside RUNTIME for the same
# reason as the workspace view.
VOLUMES = Path("/var/lib/capsem/volumes")
# Unpacked image roots, one per digest, on the same overlay: a named session
# unpacks its image once instead of on every launch.
ROOTS = Path("/var/lib/capsem/roots")
# The session's own layer: everything the workload writes to its root, above
# whichever image it runs. capsem-init binds it from the VM's ext4 system disk
# (an overlay upper cannot sit on the VM's own overlay root), so it is kept by
# a named session, copied by a fork, gone with an ephemeral one -- and kept
# when the session changes image, because it never belonged to one.
LAYER = Path("/var/lib/capsem/layer")
# Where the workload's root is assembled: the image below, the layer above.
MERGED = Path("/var/lib/capsem/rootfs")
DIGEST = re.compile(r"^sha256:[0-9a-f]{64}$")
# The image's blobs, each named by its SHA-256: the host's read-only VirtioFS
# device (capsem-core `session::IMAGE_SHARE_TAG`), holding that image and
# nothing else. Mounted here, in this launcher's private mount namespace, only
# while an image is unpacked.
IMAGE_SHARE_TAG = "capsem-image"
IMAGE_SHARE = Path("/run/capsem-image")
LAUNCH_CONTROL_LIMIT = 16 * 1024 * 1024
MCP_SETUP_LIMIT = 1024 * 1024
MCP_START_TIMEOUT = 10
MCP_STOP_TIMEOUT = 3
WORKLOAD_CGROUP = "/capsem-container"
CGROUP_ROOT = Path("/sys/fs/cgroup")
# A manifest is JSON of a few KiB; never read an unbounded one.
MANIFEST_LIMIT = 4 * 1024 * 1024
OCI_MANIFEST = "application/vnd.oci.image.manifest.v1+json"
BLOB_CHUNK = 1024 * 1024
# Published filesystem artifacts use the image puller's 4 GiB bound and the
# mapping images/ci/rootfs.py packs into the EROFS inode owners.
ROOTFS_LIMIT = 4 * 1024**3
PUBLISHED_ID_MAP = {"containerID": 0, "hostID": 100000, "size": 65536}
# Every id the workload maps lies at or above this, clear of the VM's own
# system and user ids, so container root is no uid the VM trusts.
# An image declares the memory it cannot run without, in MiB.
MEMORY_LABEL = "org.capsem.memory.min"
CPU_PERIOD = 100000
# The VM workspace (the host-visible share) and, inside it, this launcher's
# own stage. The service names where the container sees the workspace.
VM_WORKSPACE = "/root"
STAGE = ".capsem-image"
# Markers in the stage the service reads (capsem-core `container`): `ready`,
# the image is staged and unpacked, and a boot relaunches it; `running`, runc
# started the workload; `failed`, a launch ended without starting it;
# `exited`, a workload that started has ended, holding its exit code.
RUNNING = "running"
FAILED = "failed"
EXITED = "exited"
CONTAINER = "workload"
# The one runtime state root: the launch and every later exec name it.
RUNC = ("runc", "--rootless=true", "--root", str(RUNTIME / "state"))
# The terminal's shell in the workload: the image's bash when it has one.
TERMINAL_SHELL = ["/bin/sh", "-c", "command -v bash >/dev/null 2>&1 && exec bash -l; exec sh -l"]
TERMINAL_ENV = {"TERM": "xterm-256color", "COLORTERM": "truecolor"}
ATTACH_INTERVAL = 1.0
COMMAND_TIMEOUT = 30
# Large test-tooling images can take longer to materialize when several VMs
# unpack in parallel. Keep this below the service's 110-second create wait.
IMAGE_UNPACK_TIMEOUT = 90
# A detached workload's actual terminal, handed off by runc. The launcher
# owns its master and reaps the workload, retaining its exit status.
CONSOLE = RUNTIME / "console.sock"
# What a terminal that attaches late is shown first: the newest output, enough
# for a TUI's last screen.
REPLAY_LIMIT = 256 * 1024
# The VM trusts the Capsem CA through this bundle; the container gets the same
# file read-only, so TLS it opens terminates at the host MITM like VM traffic.
CA_BUNDLE = "/etc/ssl/certs/ca-certificates.crt"
IPTABLES = "iptables-nft"
# One veth pair per workload: the VM end is the container's only gateway.
HOST_LINK = "capsem0"
CONTAINER_LINK = "eth0"
# A cable's MTU (`LINK_MTU` in capsem-proto). Both ends of the veth match it:
# at the default 1500 the kernel cuts every packet into 44 frames, which are
# slow to carry and overrun the 64 frames a switch port queues.
LINK_MTU = 65521
GATEWAY = "10.0.1.1"
CONTAINER_ADDRESS = "10.0.1.2"
NAT_CHAIN = "CAPSEM_CONTAINER_NAT"
INPUT_CHAIN = "CAPSEM_CONTAINER_IN"
# The VM's network cables: one tap per network it is plugged into, each to
# that network's switch (capsem-tun names them cable<N>). They come and go
# while the container runs, so rules name them all by prefix.
CABLES = "cable+"
# `-m tcp` appears only with a port match; a destination-only rule has none.
REDIRECT_RULE = re.compile(
    r"^-A OUTPUT (?:-d (\S+) )?-p (udp|tcp) (?:-m \2 --dport (\d+) )?"
    r"-j REDIRECT --to-ports (\d+)$"
)
RETURN_RULE = re.compile(r"^-A OUTPUT -d (\S+) -j RETURN$")

CLONE_NEWUSER = 0x10000000
# The mount API's syscalls have one number on every architecture.
OPEN_TREE, MOVE_MOUNT, MOUNT_SETATTR = 428, 429, 442
OPEN_TREE_CLONE = 1
AT_FDCWD = -100
AT_EMPTY_PATH = 0x1000
MOVE_MOUNT_F_EMPTY_PATH = 0x4
MOUNT_ATTR_IDMAP = 0x00100000


class MountAttr(ctypes.Structure):
    _fields_ = [(name, ctypes.c_uint64) for name in ("attr_set", "attr_clr", "propagation", "userns_fd")]


class LoopInfo64(ctypes.Structure):
    _fields_ = (
        [(name, ctypes.c_uint64) for name in ("device", "inode", "rdevice", "offset", "sizelimit")]
        + [(name, ctypes.c_uint32) for name in ("number", "encrypt_type", "encrypt_key_size", "flags")]
        + [("file_name", ctypes.c_uint8 * 64), ("crypt_name", ctypes.c_uint8 * 64),
           ("encrypt_key", ctypes.c_uint8 * 32), ("init", ctypes.c_uint64 * 2)]
    )


class LoopConfig(ctypes.Structure):
    _fields_ = [("fd", ctypes.c_uint32), ("block_size", ctypes.c_uint32),
               ("info", LoopInfo64), ("reserved", ctypes.c_uint64 * 8)]


@contextlib.contextmanager
def loop_device(fd):
    """Bind a read-only, auto-clearing loop to the exact verified descriptor.

    mount -o loop canonicalizes /proc/self/fd and reopens the backing path.
    A read-only VirtioFS share can refuse that second open after verification.
    LOOP_CONFIGURE instead takes the held descriptor (Linux uapi/linux/loop.h).
    Keep a read-only loop handle until unmount; a writer prevents exclusive mount.
    """
    control = os.open("/dev/loop-control", os.O_RDWR | os.O_CLOEXEC | os.O_NOFOLLOW)
    try:
        number = fcntl.ioctl(control, 0x4C82)  # LOOP_CTL_GET_FREE
    finally:
        os.close(control)
    device = f"/dev/loop{number}"
    loop = os.open(device, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
    try:
        config = LoopConfig()
        config.fd = fd
        config.info.flags = 1 | 4  # LO_FLAGS_READ_ONLY | LO_FLAGS_AUTOCLEAR
        fcntl.ioctl(loop, 0x4C0A, bytes(config))  # LOOP_CONFIGURE
        yield device
    finally:
        os.close(loop)


def configure(unpacked, image, options, detached=False):
    for key in ("capabilities", "seccomp", "id_map", "resources"):
        if key not in options:
            raise ValueError(f"stage options carry no {key}; refusing to run the workload without it")
    process = unpacked["process"]
    metadata = image.get("config") or {}
    id_map = checked_id_map(options["id_map"])
    resources = checked_resources(options["resources"])
    needs = (metadata.get("Labels") or {}).get(MEMORY_LABEL)
    if needs is not None:
        if not (isinstance(needs, str) and needs.isdigit()):
            raise ValueError(f"image label {MEMORY_LABEL} must be a whole number of MiB")
        has = resources["memory_bytes"] // (1024 * 1024)
        if int(needs) > has:
            raise ValueError(f"image needs {needs} MiB of memory; this VM gives its workload {has} MiB")
    if options["args"]:
        process["args"] = (metadata.get("Entrypoint") or []) + options["args"]
    if not process.get("args") or not process["args"][0]:
        raise ValueError("image has no command")
    environment = dict(entry.split("=", 1) for entry in process.get("env", []))
    environment.update(
        dict.fromkeys(("SSL_CERT_FILE", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE", "NODE_EXTRA_CA_CERTS"), CA_BUNDLE)
    )
    # Detached, nothing is attached when the command starts: an interactive
    # one (a shell, an agent's TUI) would read end-of-file and exit at once.
    # It runs on a terminal the launcher holds, as `docker run -dit` does.
    if detached:
        environment.update(TERMINAL_ENV)
    environment.update(options["env"])
    # One guest -> session browser rail for graphical and terminal workloads.
    # The helper and socket directory are read-only runtime mounts below.
    environment["BROWSER"] = "/usr/local/bin/xdg-open"
    environment["PATH"] = ":".join(dict.fromkeys(["/usr/local/bin", *environment.get("PATH", "/usr/bin:/bin").split(":")]))
    process.update(
        terminal=detached,
        env=[f"{key}={value}" for key, value in environment.items()],
        noNewPrivileges=True,
        # The host decides what the workload holds and which syscalls it may
        # make (capsem-core container::seccomp); a stage without them is
        # refused rather than run with the runtime's defaults.
        capabilities={
            key: list(options["capabilities"]) if key in {"bounding", "effective", "permitted"} else []
            for key in ("bounding", "effective", "permitted", "inheritable", "ambient")
        },
        rlimits=[{"type": "RLIMIT_NOFILE", "hard": 4096, "soft": 4096}],
    )
    if detached:
        process["consoleSize"] = {"height": 24, "width": 80}
    else:
        process.pop("consoleSize", None)
    volumes = metadata.get("Volumes") or {}
    if len(volumes) > 32:
        raise ValueError("image declares too many volumes")
    for volume in volumes:
        if not _safe_mount_point(volume):
            raise ValueError(f"unsafe image volume: {volume}")
    workspace = options.get("workspace")
    if workspace is not None and not _safe_mount_point(workspace):
        raise ValueError(f"unsafe workspace mount point: {workspace}")
    mounts = [
        {
            "destination": "/proc",
            "type": "proc",
            "source": "proc",
            "options": ["nosuid", "nodev", "noexec"],
        },
        {
            "destination": "/dev",
            "type": "tmpfs",
            "source": "tmpfs",
            "options": ["nosuid", "noexec", "mode=755", "size=1m"],
        },
        # A private instance for the workload's own terminals (`runc exec -t`);
        # no gid=, which the user namespace does not map. runc links /dev/ptmx.
        {
            "destination": "/dev/pts",
            "type": "devpts",
            "source": "devpts",
            "options": ["nosuid", "noexec", "newinstance", "ptmxmode=0666", "mode=0620"],
        },
        {
            "destination": "/dev/shm",
            "type": "tmpfs",
            "source": "shm",
            "options": ["nosuid", "nodev", "noexec", "mode=1777", f"size={shm_bytes(resources)}"],
        },
    ]
    mounts.extend(
        {
            "destination": path,
            "type": "tmpfs",
            "source": "tmpfs",
            "options": ["nosuid", "nodev", "noexec", "mode=1777", "size=64m"],
        }
        for path in sorted({"/scratch", "/tmp", "/run"} - set(volumes))
    )
    # The image's declared state, on the VM's system overlay (volume_dir).
    mounts.extend(
        {
            "destination": path,
            "type": "bind",
            "source": str(volume_dir(path)),
            "options": ["bind", "rw", "nosuid", "nodev"],
        }
        for path in sorted(volumes)
        if workspace is None or not (path == "/home" or path.startswith("/home/"))
    )
    mounts.extend(
        {
            "destination": destination,
            "type": "bind",
            "source": source,
            "options": ["bind", "ro", "nosuid", "nodev", "noexec"],
        }
        for destination, source in (
            ("/etc/resolv.conf", str(RUNTIME / "resolv.conf")),
            ("/etc/hosts", str(RUNTIME / "hosts")),
            (CA_BUNDLE, CA_BUNDLE),
        )
    )
    if workspace is not None:
        # After the volumes, so an image's own volume at this path cannot hide
        # it. Writable: a workload leaves its outputs here for the host.
        mounts.append(
            {
                "destination": workspace,
                "type": "bind",
                "source": str(WORKSPACE_VIEW),
                "options": ["bind", "rw", "nosuid", "nodev"],
            }
        )
        # The stage holds this launcher, which runs as root in the VM on every
        # relaunch, and options.json with the workload's environment: the
        # container must neither read nor replace it.
        mounts.append(
            {
                "destination": f"{workspace}/{STAGE}",
                "type": "tmpfs",
                "source": "tmpfs",
                "options": ["ro", "nosuid", "nodev", "noexec", "mode=000", "size=4k"],
            }
        )
    mounts.extend(_home["mounts"](workspace, WORKSPACE_VIEW, STAGE))
    mounts.extend(_workspace["alias_mounts"](image, workspace, str(WORKSPACE_VIEW), STAGE))
    mounts.extend(
        {
            "destination": destination,
            "type": "bind",
            "source": source,
            "options": ["bind", "ro", "nosuid", "nodev", *extra],
        }
        for destination, source, extra in (
            ("/usr/local/bin/xdg-open", "/run/capsem-sysutil", []),
            ("/usr/local/bin/capsem-credential-login", "/run/capsem-sysutil", []),
            ("/run/capsem-browser", "/run/capsem-browser", ["noexec"]),
        )
    )
    configured = {
        "ociVersion": "1.0.2",
        # The image under the session's layer (mount_layer): writable like a
        # container, and the image itself is never written.
        "root": {"path": str(MERGED), "readonly": False},
        "hostname": HOSTNAME,
        "process": process,
        "mounts": mounts,
        "hooks": {
            "prestart": [_launcher_hook("--network-ready")],
            # Once the workload's process started: what makes it `running`.
            "poststart": [_launcher_hook("--started")],
        },
        "linux": {
            "namespaces": [
                {"type": name} for name in ("user", "pid", "mount", "ipc", "uts", "network")
            ],
            "uidMappings": [id_map],
            "gidMappings": [id_map],
            "cgroupsPath": WORKLOAD_CGROUP,
            "resources": {
                "memory": {"limit": resources["memory_bytes"], "swap": resources["memory_bytes"]},
                "pids": {"limit": resources["pids"]},
                "cpu": {"quota": resources["cpu_millis"] * CPU_PERIOD // 1000, "period": CPU_PERIOD},
            },
            "maskedPaths": [
                "/proc/kcore",
                "/proc/keys",
                "/proc/timer_list",
                "/proc/scsi",
            ],
            "readonlyPaths": [
                "/proc/sys",
                "/proc/sysrq-trigger",
                "/proc/irq",
                "/proc/bus",
            ],
            "seccomp": options["seccomp"],
        },
    }
    return _preparation["configure"](configured, options.get("startup"), options.get("repositories"), workspace)


def _launcher_hook(argument):
    """A runc hook running this launcher with `argument`, in the VM."""
    return {
        "path": "/usr/bin/python3",
        "args": ["/usr/bin/python3", "-I", str(Path(__file__).resolve()), argument],
        "env": ["PATH=/usr/sbin:/usr/bin:/sbin:/bin"],
        "timeout": 5,
    }


def hook_pid(state):
    """The workload's pid, from the OCI state runc gives every hook."""
    pid = int(json.load(state)["pid"])
    if pid <= 1:
        raise ValueError("invalid workload pid")
    return pid


def startup_mark(stage):
    """Private, best-effort clock observations; never workload or secret data."""
    with contextlib.suppress(OSError), (RUNTIME / "startup-timing.jsonl").open("a") as output:
        output.write(json.dumps({"stage": stage, "monotonic_s": time.monotonic()}) + "\n")


def workload_started(stage, pid):
    """Mark the workload running: runc's poststart hook, once its process
    started. The service reads this marker, so `running` -- and a create
    that waited for it -- means an exec can enter the workload.

    runc writes its own `--pid-file` only after this hook returns, and port
    forwarding reads that file, so the pid it was given is recorded first."""
    startup_mark("workload_started")
    staging = RUNTIME / "workload.pid.started"
    staging.write_text(str(pid))
    staging.replace(RUNTIME / "workload.pid")
    (stage / RUNNING).write_text("1\n")


def clear_launch_markers(stage):
    """A launch starts from nothing the last one of a named session left."""
    for marker in (RUNNING, FAILED, EXITED, "preparing"):
        (stage / marker).unlink(missing_ok=True)


def launch_ended(stage, code):
    """runc returned. A workload that never started is a failed launch, which
    the service reports instead of waiting for it to start; one that started
    has exited, and the service reports that, with its code, instead of
    calling it running."""
    if (stage / RUNNING).exists():
        (stage / EXITED).write_text(f"{code}\n")
    elif not (stage / FAILED).exists():
        (stage / FAILED).write_text("1\n")


def volume_dir(path):
    """Where the VM keeps the image volume mounted at `path`: readable, and
    distinct for every path (`/a/b` and `/a_b` never share)."""
    digest = hashlib.sha256(path.encode()).hexdigest()[:16]
    return VOLUMES / f"{path.strip('/').replace('/', '_')}-{digest}"


def prepare_volumes(volumes, rootfs, id_map):
    """Create each image volume once, seeded with the image's own content at
    that path (already owned within the map by umoci), or empty and owned by
    the mapped root. An existing volume is the session's state and is kept."""
    VOLUMES.mkdir(parents=True, exist_ok=True, mode=0o711)
    for path in volumes:
        target = volume_dir(path)
        if target.exists():
            continue
        seed = rootfs / path.lstrip("/")
        staging = target.with_name(target.name + ".new")
        shutil.rmtree(staging, ignore_errors=True)
        # This runs as VM root, and a link on the way could reach the VM's
        # own files. Seed only a real directory reached without one.
        if seed.is_dir() and seed.resolve() == rootfs.resolve() / path.lstrip("/"):
            command("cp", "-a", "--", str(seed), str(staging))
        else:
            staging.mkdir(mode=0o755)
            os.chown(staging, id_map["hostID"], id_map["hostID"])
        staging.rename(target)


def _syscall_check(result):
    if result < 0:
        number = ctypes.get_errno()
        raise OSError(number, os.strerror(number))
    return result


def workspace_mappings(id_map, user):
    """Map stable VM-root metadata to the workload's actual uid and gid,
    while keeping every workload identity representable for chown and archive
    extraction. The first namespace id rotates to the image user's parent id;
    the remaining ranges fill the gap without overlapping either id space."""
    id_map = checked_id_map(id_map)
    if user is None:
        mapping = f"{id_map['containerID']} {id_map['hostID']} {id_map['size']}\n"
        return dict.fromkeys(("uid_map", "gid_map"), mapping)
    if not isinstance(user, dict):
        raise TypeError("workspace owner must name the image user")
    mappings = {}
    for field in ("uid", "gid"):
        value = user.get(field)
        if type(value) is not int or not 0 <= value < id_map["size"]:
            raise ValueError(f"workspace owner {field} is outside the workload namespace")
        if value == 0:
            mappings[field + "_map"] = f"0 {id_map['hostID']} {id_map['size']}\n"
            continue
        lines = [f"0 {id_map['hostID'] + value} 1", f"1 {id_map['hostID']} {value}"]
        remaining = id_map["size"] - value - 1
        if remaining:
            lines.append(f"{value + 1} {id_map['hostID'] + value + 1} {remaining}")
        mappings[field + "_map"] = "\n".join(lines) + "\n"
    return mappings


def idmap_workspace(id_map, target, user=None):
    """Mount the VM workspace at `target` through the workload's id map.

    Stable VM uid 0 becomes the image user's uid, including non-root users.
    The original map remains available to backends with caller-owned metadata.
    runc 1.1 makes no idmapped mounts; its bind of this one
    keeps the idmap. The map comes from a user namespace held open by a child
    for as long as the mount is being made.
    """
    libc = ctypes.CDLL(None, use_errno=True)
    ready_read, ready_write = os.pipe()
    hold_read, hold_write = os.pipe()
    child = os.fork()
    if child == 0:
        os.close(ready_read)
        os.close(hold_write)
        os.write(ready_write, b"1" if libc.unshare(CLONE_NEWUSER) == 0 else b"0")
        os.read(hold_read, 1)
        os._exit(0)
    os.close(ready_write)
    os.close(hold_read)
    try:
        if os.read(ready_read, 1) != b"1":
            raise OSError("cannot create the workload's user namespace")
        for name, mapping in workspace_mappings(id_map, user).items():
            Path(f"/proc/{child}/{name}").write_text(mapping)
        userns = os.open(f"/proc/{child}/ns/user", os.O_RDONLY | os.O_CLOEXEC)
        tree = None
        try:
            tree = _syscall_check(
                libc.syscall(OPEN_TREE, AT_FDCWD, VM_WORKSPACE.encode(), OPEN_TREE_CLONE | os.O_CLOEXEC)
            )
            attr = MountAttr(MOUNT_ATTR_IDMAP, 0, 0, userns)
            _syscall_check(
                libc.syscall(MOUNT_SETATTR, tree, b"", AT_EMPTY_PATH, ctypes.byref(attr), ctypes.sizeof(attr))
            )
            _syscall_check(libc.syscall(MOVE_MOUNT, tree, b"", AT_FDCWD, str(target).encode(), MOVE_MOUNT_F_EMPTY_PATH))
        finally:
            if tree is not None:
                os.close(tree)
            os.close(userns)
    finally:
        os.close(ready_read)
        os.close(hold_write)
        os.waitpid(child, 0)


def command(*args, check=True, timeout=COMMAND_TIMEOUT, **kwargs):
    return subprocess.run(args, check=check, timeout=timeout, **kwargs)


def hosts_file():
    """The container's own names, on its own loopback, as any runtime supplies
    them: an image's /etc/hosts is whatever its build left, usually nothing."""
    return f"127.0.0.1\tlocalhost {HOSTNAME}\n"


def resolv_conf():
    """Same resolver contract as the VM, pointed at the container's gateway."""
    return f"nameserver {GATEWAY}\noptions timeout:6 attempts:2\n"


def derive_redirects(output_rules):
    """(protocol, destination port, proxy port, destination) for every VM
    interception rule; the port or the destination may be None when the rule
    matched on the other alone.

    The VM's `nat OUTPUT` chain is the single statement of which ports are
    intercepted and where; mirroring it keeps the container on exactly the
    VM's policy when that list changes.
    """
    redirects = []
    for line in output_rules.splitlines():
        match = REDIRECT_RULE.match(line.strip())
        if match:
            destination, protocol, port, proxy = match.groups()
            redirects.append(
                (protocol, int(port) if port else None, int(proxy), destination)
            )
    return redirects


def derive_returns(output_rules):
    """Destinations the VM exempts from interception: its private networks,
    whose traffic leaves through their cables rather than a proxy."""
    return [
        match.group(1)
        for match in map(RETURN_RULE.match, (line.strip() for line in output_rules.splitlines()))
        if match
    ]


def open_cables(run, sysctl_root):
    """Let the container use the VM's cables: every protocol to a member
    leaves through the cable that routes it, as that cable's address, and
    what a cable delivers to one of the VM's own addresses is the container's. MASQUERADE takes the address
    when a packet leaves, so a cable plugged after the container started
    carries it as well. Forwarding is for the container alone: a VM on two
    networks never carries one network's packets onto the other.
    """
    run(
        IPTABLES,
        "-t",
        "nat",
        "-A",
        "POSTROUTING",
        "-o",
        CABLES,
        "-s",
        CONTAINER_ADDRESS,
        "-j",
        "MASQUERADE",
    )
    run(
        IPTABLES,
        "-t",
        "nat",
        "-A",
        NAT_CHAIN,
        "-i",
        CABLES,
        "-m",
        "addrtype",
        "--dst-type",
        "LOCAL",
        "-j",
        "DNAT",
        "--to-destination",
        CONTAINER_ADDRESS,
    )
    # Inserted after the container's FORWARD drop, so they sit above it.
    run(IPTABLES, "-I", "FORWARD", "-i", CABLES, "-o", HOST_LINK, "-j", "ACCEPT")
    run(IPTABLES, "-I", "FORWARD", "-i", HOST_LINK, "-o", CABLES, "-j", "ACCEPT")
    # Inserted last, so it sits first: no accept can ever join two networks.
    run(IPTABLES, "-I", "FORWARD", "-i", CABLES, "-o", CABLES, "-j", "DROP")
    (sysctl_root / "net/ipv4/ip_forward").write_text("1\n")


def network_ready(pid, run=command, sysctl_root=Path("/proc/sys")):
    """Prestart hook: give the container a gateway that leads only to the VM's
    interception proxies and, when the VM has one, its private link.

    Runs in the VM's network namespace with the container's pid. Traffic from
    the container's end of the veth is DNAT'ed to the loopback proxies the VM
    already uses; everything else that reaches the VM from that interface is
    dropped, so the container cannot talk to the VM's other listeners or its
    dummy address. Members of the VM's networks are reached over the VM's
    cables, every protocol, never through a proxy (`open_cables`).
    """
    if type(pid) is not int or pid <= 0:
        raise ValueError(f"refusing network namespace pid {pid!r}")
    namespace = ["nsenter", "-t", str(pid), "-n"]
    run("ip", "-batch", "-", text=True, input=(
        f"link add {HOST_LINK} type veth peer name capsem1\n"
        f"link set capsem1 netns {pid}\n"
        f"addr add {GATEWAY}/30 dev {HOST_LINK}\n"
        f"link set {HOST_LINK} mtu {LINK_MTU} up\n"
    ))
    # DNAT to 127.0.0.1 from another interface is only routable with this.
    (sysctl_root / "net/ipv4/conf" / HOST_LINK / "route_localnet").write_text("1\n")
    run(*namespace, "ip", "-batch", "-", text=True, input=(
        "link set lo up\n"
        f"link set capsem1 name {CONTAINER_LINK}\n"
        f"addr add {CONTAINER_ADDRESS}/30 dev {CONTAINER_LINK}\n"
        f"link set {CONTAINER_LINK} mtu {LINK_MTU} up\n"
        f"route add default via {GATEWAY}\n"
    ))

    rules = run(
        IPTABLES, "-t", "nat", "-S", "OUTPUT", capture_output=True, text=True
    ).stdout
    redirects = derive_redirects(rules)
    if not redirects:
        raise ValueError("VM has no interception rules for the container to mirror")
    # Restore only our chains. --noflush preserves the VM's interception and
    # network rules; each table commits its complete replacement together.
    nat = [f":{NAT_CHAIN} - [0:0]", f"-F {NAT_CHAIN}"]
    incoming = [f":{INPUT_CHAIN} - [0:0]", f"-F {INPUT_CHAIN}"]
    # Member traffic returns before any proxy DNAT can claim it, as in the VM.
    for destination in derive_returns(rules):
        nat.append(shlex.join(["-A", NAT_CHAIN, "-i", HOST_LINK, "-d", destination, "-j", "RETURN"]))
    for protocol, port, proxy, destination in redirects:
        match_args = ["-d", destination] if destination else []
        if port is not None:
            match_args += ["--dport", str(port)]
        nat.append(shlex.join([
            "-A", NAT_CHAIN, "-i", HOST_LINK, "-p", protocol, *match_args,
            "-j", "DNAT", "--to-destination", f"127.0.0.1:{proxy}",
        ]))
        incoming.append(shlex.join([
            "-A", INPUT_CHAIN, "-i", HOST_LINK, "-d", "127.0.0.1", "-p", protocol,
            "--dport", str(proxy), "-j", "ACCEPT",
        ]))
    incoming.append(shlex.join(["-A", INPUT_CHAIN, "-i", HOST_LINK, "-j", "DROP"]))
    run(
        IPTABLES + "-restore", "--noflush", text=True,
        input="\n".join(["*nat", *nat, "COMMIT", "*filter", *incoming, "COMMIT", ""]),
    )
    for table_args, parent, target in (
        (["-t", "nat"], "PREROUTING", ["-j", NAT_CHAIN]),
        ([], "INPUT", ["-j", INPUT_CHAIN]),
        ([], "FORWARD", ["-i", HOST_LINK, "-j", "DROP"]),
    ):
        if (
            run(IPTABLES, *table_args, "-C", parent, *target, check=False).returncode
            != 0
        ):
            run(IPTABLES, *table_args, "-I", parent, *target)
    open_cables(run, sysctl_root)


def manifest_digest(options):
    """The manifest the host staged the image under: the identity of what
    will be unpacked, and the only blob the launcher trusts by name."""
    digest = options.get("manifest")
    if not (isinstance(digest, str) and DIGEST.match(digest)):
        raise ValueError(f"stage options name no valid manifest digest: {digest!r}")
    return digest


@contextlib.contextmanager
def verified_blob(share, digest, size=None, limit=None, destination=None, integrity=None):
    """Hold the exact regular blob verified, optionally copying its bytes.

    A filesystem mount uses this descriptor, so checking and using cannot
    follow different names. The share stays read-only while it is held.
    """
    if not (isinstance(digest, str) and DIGEST.match(digest)):
        raise ValueError(f"refusing OCI blob digest {digest!r}")
    if size is not None and not (type(size) is int and size >= 0):
        raise ValueError(f"refusing OCI blob size {size!r} for {digest}")
    hexdigest = digest.removeprefix("sha256:")
    count = 0
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK
    with os.fdopen(os.open(share / hexdigest, flags), "rb") as source:
        if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
            raise ValueError(f"OCI blob {digest} is not a regular file")
        if integrity is not None:
            if destination is not None or size is None or os.fstat(source.fileno()).st_size != size:
                raise ValueError("invalid prepared root integrity bounds")
            if not re.fullmatch(r"blake3:[0-9a-f]{64}", integrity):
                raise ValueError("invalid prepared root BLAKE3 integrity digest")
            try:
                command("/run/capsem-sysutil", "verify-blob", integrity, str(size), stdin=source)
            except subprocess.CalledProcessError as error:
                raise ValueError("prepared root BLAKE3 integrity mismatch") from error
            source.seek(0)
            yield source, size
            return
        hasher = hashlib.sha256()
        output_context = (
            destination.open("xb") if destination is not None else contextlib.nullcontext()
        )
        with output_context as output:
            while chunk := source.read(BLOB_CHUNK):
                count += len(chunk)
                if (size is not None and count > size) or (limit is not None and count > limit):
                    raise ValueError(f"OCI blob {digest} is larger than its descriptor")
                hasher.update(chunk)
                if output is not None:
                    output.write(chunk)
        if hasher.hexdigest() != hexdigest or (size is not None and count != size):
            raise ValueError(f"OCI blob digest mismatch: {digest}")
        source.seek(0)
        yield source, count


def copy_verified(share, digest, destination, size=None, limit=None):
    """Copy a verified blob for the universal OCI unpack path."""
    with verified_blob(share, digest, size=size, limit=limit, destination=destination) as (
        _,
        count,
    ):
        return count


def assemble(share, digest, layout, layers=True):
    """A private OCI layout of the image `digest` names, every blob copied
    from the share and verified before umoci sees it: the manifest against
    the digest the host pinned, its config and layers against the manifest's
    descriptors. The index is written here, naming only that manifest."""
    blobs = layout / "blobs" / "sha256"
    blobs.mkdir(parents=True)
    manifest_path = blobs / digest.removeprefix("sha256:")
    size = copy_verified(share, digest, manifest_path, limit=MANIFEST_LIMIT)
    manifest = json.loads(manifest_path.read_bytes())
    descriptors = [manifest["config"]]
    if layers:
        descriptors.extend(manifest["layers"])
    for descriptor in descriptors:
        target = blobs / str(descriptor["digest"]).removeprefix("sha256:")
        # A layer listed twice is one blob, verified once.
        if not target.exists():
            copy_verified(share, descriptor["digest"], target, size=descriptor["size"])
    (layout / "oci-layout").write_text('{"imageLayoutVersion":"1.0.0"}')
    index = {
        "schemaVersion": 2,
        "manifests": [
            {
                "mediaType": manifest.get("mediaType", OCI_MANIFEST),
                "digest": digest,
                "size": size,
                "annotations": {"org.opencontainers.image.ref.name": "image"},
            }
        ],
    }
    (layout / "index.json").write_text(json.dumps(index))


@contextlib.contextmanager
def image_share(run=None):
    """The host's image share, mounted read-only for as long as the image is
    read. The launcher runs in its own mount namespace, so the mount is gone
    with it even when it is killed mid-unpack."""
    run = run or command
    if os.path.ismount(IMAGE_SHARE):
        yield IMAGE_SHARE
        return
    IMAGE_SHARE.mkdir(mode=0o700, parents=True, exist_ok=True)
    run("mount", "-t", "virtiofs", "-o", "ro,nosuid,nodev,noexec", IMAGE_SHARE_TAG, str(IMAGE_SHARE))
    try:
        yield IMAGE_SHARE
    finally:
        run("umount", str(IMAGE_SHARE), check=False)


@contextlib.contextmanager
def published_root(options, id_map, share=None, run=None):
    """A published, verified EROFS lower and the usual umoci runtime config.

    The host already bound the artifact to the admitted platform image. The
    guest verifies its payload and holds the same descriptor through mount
    and use; no filesystem bytes are copied into the session overlay.
    """
    descriptor = options.get("rootfs")
    if (
        not isinstance(descriptor, dict)
        or set(descriptor) != {"digest", "integrity", "size"}
        or not isinstance(descriptor["digest"], str)
        or not DIGEST.fullmatch(descriptor["digest"])
        or not isinstance(descriptor["integrity"], str)
        or not re.fullmatch(r"blake3:[0-9a-f]{64}", descriptor["integrity"])
        or type(descriptor["size"]) is not int
        or not 0 < descriptor["size"] <= ROOTFS_LIMIT
    ):
        raise ValueError(f"refusing published rootfs descriptor {descriptor!r}")
    if checked_id_map(id_map) != PUBLISHED_ID_MAP:
        raise ValueError("published rootfs inode mapping differs from the workload mapping")
    digest = manifest_digest(options)
    share, run = share or image_share, run or command
    bundle, layout = RUNTIME / "bundle", RUNTIME / "image"
    lower = bundle / "rootfs"
    lower.mkdir(mode=0o711, parents=True)
    bundle.chmod(0o711)
    with share() as blobs:
        startup_mark("image_metadata_start")
        assemble(blobs, digest, layout, layers=False)
        manifest = json.loads(
            (layout / "blobs/sha256" / digest.removeprefix("sha256:")).read_bytes()
        )
        image = json.loads(
            (
                layout / "blobs/sha256" / manifest["config"]["digest"].removeprefix("sha256:")
            ).read_bytes()
        )
        startup_mark("erofs_verify_start")
        with (
            verified_blob(
                blobs, descriptor["digest"], size=descriptor["size"], limit=ROOTFS_LIMIT,
                integrity=descriptor["integrity"],
            ) as (blob, _),
            loop_device(blob.fileno()) as device,
        ):
            startup_mark("erofs_verified")
            try:
                run(
                    "mount",
                    "-t",
                    "erofs",
                    "-o",
                    "ro,nosuid,nodev",
                    device,
                    str(lower),
                )
                startup_mark("erofs_mounted")
                mapping = f"{id_map['containerID']}:{id_map['hostID']}:{id_map['size']}"
                run(
                    "umoci",
                    "raw",
                    "runtime-config",
                    "--uid-map",
                    mapping,
                    "--gid-map",
                    mapping,
                    "--image",
                    f"{layout}:image",
                    "--rootfs",
                    str(lower),
                    str(bundle / "config.json"),
                )
                startup_mark("runtime_configured")
                runtime = json.loads((bundle / "config.json").read_bytes())
                shutil.rmtree(layout)
                yield bundle, image, runtime
            finally:
                run("umount", str(lower), check=False)


def unpacked_root(digest, id_map, share=image_share):
    """The image's unpacked root for this launch: (bundle, image config,
    umoci's runtime config). Unpacked once per manifest digest and kept on
    the VM's overlay; a relaunch of a named session reuses it and never reads
    the share. Only the current digest's root is kept."""
    ROOTS.mkdir(parents=True, exist_ok=True, mode=0o711)
    root = ROOTS / digest.removeprefix("sha256:")
    for other in ROOTS.iterdir():
        if other != root:
            shutil.rmtree(other, ignore_errors=True)
    if not (root / "ready").is_file():
        shutil.rmtree(root, ignore_errors=True)
        root.mkdir(mode=0o711)
        layout = RUNTIME / "image"
        layout.mkdir()
        with share() as blobs:
            assemble(blobs, digest, layout)
        manifest = json.loads((layout / "blobs/sha256" / digest.split(":")[1]).read_text())
        image_config = (layout / "blobs/sha256" / manifest["config"]["digest"].split(":")[1]).read_text()
        mapping = f"{id_map['containerID']}:{id_map['hostID']}:{id_map['size']}"
        # Owned by the mapped ids, so the root filesystem is container root's.
        command(
            "umoci", "unpack", "--uid-map", mapping, "--gid-map", mapping,
            "--image", f"{layout}:image", str(root / "bundle"),
            timeout=IMAGE_UNPACK_TIMEOUT,
        )
        (root / "bundle").chmod(0o711)
        shutil.copyfile(root / "bundle" / "config.json", root / "runtime.json")
        (root / "image.json").write_text(image_config)
        shutil.rmtree(layout)
        (root / "ready").write_text(digest + "\n")
    return (
        root / "bundle",
        json.loads((root / "image.json").read_text()),
        json.loads((root / "runtime.json").read_text()),
    )


def mount_layer(lower, run=None):
    """Assemble the workload's root at MERGED: the image's unpacked root as the
    read-only lower, the session's layer as upper. A lower that changed since
    the layer was written is allowed: index, redirects and metacopy are off,
    so the layer records only whole files and whiteouts and applies to any
    image."""
    run = run or command
    if not os.path.ismount(LAYER):
        raise RuntimeError(f"{LAYER} is not mounted: capsem-init gives every session its layer")
    upper, work = LAYER / "upper", LAYER / "work"
    for directory in (upper, work):
        directory.mkdir(mode=0o755, exist_ok=True)
    # The merged root takes its owner and mode from the upper: the image's
    # root, so container root owns / as it does in the image.
    image_root = lower.stat()
    os.chown(upper, image_root.st_uid, image_root.st_gid)
    upper.chmod(image_root.st_mode & 0o7777)
    MERGED.mkdir(mode=0o711, exist_ok=True)
    if os.path.ismount(MERGED):  # a launch this boot that never got to unmount
        run("umount", str(MERGED))
    options = f"lowerdir={lower},upperdir={upper},workdir={work},index=off,redirect_dir=off,metacopy=off"
    run("mount", "-t", "overlay", "overlay", "-o", options, str(MERGED))


def launch_options():
    fd = os.open(IMAGE_SHARE / "options.json", os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
    with os.fdopen(fd, "rb") as source:
        if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
            raise ValueError("launch options are not a regular file")
        value = source.read(LAUNCH_CONTROL_LIMIT + 1)
    if len(value) > LAUNCH_CONTROL_LIMIT:
        raise ValueError("launch options exceed byte limit")
    return json.loads(value)


def run(stage, detached=False):
    # A second workload cannot overwrite live state. Traversable, not listable:
    # runc sets the container up as the mapped root, which must reach the
    # bundle and the resolver file through here.
    RUNTIME.mkdir(mode=0o711)
    RUNTIME.chmod(0o711)
    startup_mark("launch_start")
    state = RUNTIME / "state"
    process = None
    code = None
    roots = contextlib.ExitStack()
    stage.mkdir(mode=0o700, parents=True, exist_ok=True)
    if stage.is_symlink():
        raise ValueError("workload runtime markers cannot be a symbolic link")
    clear_launch_markers(stage)
    try:
        options = launch_options()
        id_map = checked_id_map(options.get("id_map"))
        if options.get("rootfs") is None:
            bundle, image, unpacked = unpacked_root(manifest_digest(options), id_map)
        else:
            bundle, image, unpacked = roots.enter_context(published_root(options, id_map))
        if options.get("workspace") is not None:
            WORKSPACE_VIEW.mkdir(mode=0o700, exist_ok=True)
            user = _workspace["workspace_user"](
                image, options.get("workspace"), options.get("workspace_owner"), unpacked["process"]["user"]
            )
            idmap_workspace(id_map, WORKSPACE_VIEW, user)
        config_path = bundle / "config.json"
        mount_layer(bundle / "rootfs")
        config = configure(unpacked, image, options, detached=detached)
        # configure() has refused any unsafe volume path by now.
        prepare_volumes(
            (image.get("config") or {}).get("Volumes") or {},
            bundle / "rootfs",
            checked_id_map(options["id_map"]),
        )
        if options.get("workspace") is not None:
            user = config["process"]["user"]
            owner = tuple(id_map["hostID"] + user[key] for key in ("uid", "gid"))
            _home["prepare"](
                _home["sources"](bundle / "rootfs", (image.get("config") or {}).get("Volumes") or {}, volume_dir),
                WORKSPACE_VIEW, LAYER, owner, id_map,
            )
        if _workspace["enabled"](image, options.get("workspace")):
            workspace_mappings(id_map, user)  # Reject identities outside the existing map.
            _workspace["import_scratch"](WORKSPACE_VIEW / "capsem", WORKSPACE_VIEW, LAYER, owner, id_map=id_map)
        config_path.write_text(json.dumps(config))
        (RUNTIME / "resolv.conf").write_text(resolv_conf())
        (RUNTIME / "hosts").write_text(hosts_file())
        startup_mark("workload_configured")
        (stage / "ready").write_text("1\n")
        pid_file = RUNTIME / "workload.pid"
        argv = [*RUNC, "run", "--no-new-keyring", "--pid-file", str(pid_file), "--bundle", str(bundle)]
        preparation = None
        if options.get("startup") is not None or options.get("repositories") is not None:
            preparation = roots.enter_context(_preparation["Bridge"](
                stage, options.get("startup"), lambda: command(*RUNC, "kill", "--all", CONTAINER, "KILL", check=False, timeout=5),
                repositories=options.get("repositories") is not None,
            ))
            argv += ["--preserve-fds", "2"]
        if not detached:
            process = (preparation.spawn if preparation else subprocess.Popen)([*argv, CONTAINER])
            code = preparation.wait(process) if preparation else process.wait()
            return code
        # Detached: nothing is attached, so the workload runs on a terminal
        # this launcher holds for as long as it runs.
        # The console listens before runc starts, so a terminal never finds
        # the workload running without it and enters a separate shell.
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            listener.bind(str(CONSOLE))
            CONSOLE.chmod(0o600)
            listener.listen()
            process = RuntimeConsole()
            start_options = {"spawn": preparation.spawn} if preparation else {}
            master = process.start(argv, CONTAINER, RUNTIME / "runc-console.sock", pid_file, COMMAND_TIMEOUT, **start_options)
            console_options = {"preparation": preparation} if preparation else {}
            Console(master, listener, replay_limit=REPLAY_LIMIT, **console_options).serve()
        code = process.wait()
        return code
    finally:
        # The merged overlay releases its lower before the published-root
        # context releases the EROFS mount, descriptor and image share.
        with roots:
            launch_ended(stage, code)
            if (state / CONTAINER).exists():
                command(*RUNC, "delete", "--force", CONTAINER)
            if isinstance(process, RuntimeConsole):
                process.close()
                process.wait(timeout=5)
            elif process is not None and process.poll() is None:
                process.wait(timeout=5)
            if os.path.ismount(MERGED):
                command("umount", str(MERGED))
        shutil.rmtree(RUNTIME)


def exec_request(encoded):
    """(argv, tty) from the host's hex-encoded JSON request (capsem-core
    `workload_exec_command`): `command` runs under the image's /bin/sh, `argv`
    runs as given."""
    request = json.loads(bytes.fromhex(encoded))
    if not isinstance(request, dict) or set(request) - {"argv", "command", "tty"}:
        raise ValueError(f"refusing exec request {request!r}")
    if ("argv" in request) == ("command" in request):
        raise ValueError("an exec request names exactly one of argv and command")
    argv = request["argv"] if "argv" in request else ["/bin/sh", "-c", request["command"]]
    tty = request.get("tty", False)
    if (
        not isinstance(argv, list)
        or not argv
        or not all(isinstance(arg, str) and "\0" not in arg for arg in argv)
        or not argv[0]
        or type(tty) is not bool
    ):
        raise ValueError(f"refusing exec request {request!r}")
    return argv, tty


def exec_process(config, argv, tty, *, workdir=None, variables=None):
    """The workload's own process with another command: the image's user, cwd
    and env, and the capabilities, rlimits and no-new-privileges `configure`
    gave it. runc exec joins its namespaces, cgroup and seccomp filter."""
    process = json.loads(json.dumps(config["process"]))
    process.update(args=argv, terminal=tty)
    if workdir is not None:
        process["cwd"] = workdir
    if variables:
        process["env"] = [entry for entry in process["env"] if entry.partition("=")[0] not in variables]
        process["env"].extend(f"{name}={value}" for name, value in variables.items())
    if tty:
        existing = {entry.split("=", 1)[0] for entry in process["env"]}
        process["env"] += [f"{key}={value}" for key, value in TERMINAL_ENV.items() if key not in existing]
    return process


def exec_argv(process_path):
    """runc exec of the process spec at `process_path` into the workload."""
    return [*RUNC, "exec", "--process", process_path, CONTAINER]


def workload_bundle(run=command):
    """The bundle the workload this VM launched runs from, or None when it is
    not running. runc's own state names it: the bundle lives under the digest's
    unpacked root, and only runc knows which one this workload started from."""
    if not (RUNTIME / "state" / CONTAINER).exists():
        return None
    state = run(*RUNC, "state", CONTAINER, stdin=subprocess.DEVNULL, check=False, capture_output=True, text=True)
    if state.returncode != 0:
        return None
    state = json.loads(state.stdout)
    return Path(state["bundle"]) if state.get("status") == "running" else None


def exec_workload(encoded):
    """Replace this launcher with `runc exec` of the request in the workload.

    The process spec travels in a memfd, so nothing is written to disk and
    nothing is left to clean up; runc reads it through /proc/self/fd.
    """
    argv, tty = exec_request(encoded)
    exec_running_workload(argv, tty)


def read_mcp_setup(fd):
    def read_exact(size):
        data = bytearray()
        while len(data) < size:
            chunk = os.read(fd, size - len(data))
            if not chunk:
                raise ValueError("incomplete setup record")
            data.extend(chunk)
        return data

    # Read directly from the descriptor so the MCP server inherits every byte
    # after the setup record, including a request queued in the same write.
    size, = struct.unpack("!I", read_exact(4))
    if not 0 < size <= MCP_SETUP_LIMIT:
        raise ValueError("invalid setup record length")
    request = json.loads(read_exact(size).decode("utf-8"))
    if not isinstance(request, dict) or request.keys() - {"argv", "workdir", "variables"}:
        raise ValueError("invalid process fields")
    argv = request.get("argv")
    workdir = request.get("workdir")
    variables = request.get("variables", {})
    if (
        not isinstance(argv, list)
        or not argv
        or not argv[0]
        or not all(isinstance(arg, str) and "\0" not in arg for arg in argv)
        or (workdir is not None and (
            not isinstance(workdir, str)
            or not workdir.startswith("/")
            or "\0" in workdir
            or any(part in (".", "..") for part in workdir.split("/"))
        ))
        or not isinstance(variables, dict)
        or not all(
            re.fullmatch(r"[A-Za-z_][A-Za-z_0-9]*", name) and isinstance(value, str) and "\0" not in value
            for name, value in variables.items()
        )
    ):
        raise ValueError("invalid process arguments, working directory or variables")
    return argv, workdir, variables


def exec_mcp_workload(fd=0):
    """Consume the scoped process setup, then enter the workload with MCP stdio."""
    try:
        argv, workdir, variables = read_mcp_setup(fd)
    except (OSError, ValueError, RecursionError):
        raise SystemExit("capsem: invalid sandbox MCP process setup") from None
    bundle = workload_bundle()
    if bundle is None:
        raise SystemExit("capsem: no container workload is running in this session")
    try:
        spec = process_spec(bundle, argv, False, workdir=workdir, variables=variables)
        try:
            status = supervise_mcp(spec)
        finally:
            os.close(spec)
    except (OSError, subprocess.TimeoutExpired):
        raise SystemExit("capsem: sandbox MCP process supervision unavailable") from None
    if status == 255:
        print("capsem: sandbox MCP launch failed; check the executable and working directory", file=sys.stderr)
    return status


def create_mcp_cgroup():
    group = CGROUP_ROOT / WORKLOAD_CGROUP.lstrip("/") / f"mcp-{uuid.uuid4().hex}"
    group.mkdir()
    if not (group / "cgroup.kill").is_file():
        group.rmdir()
        raise OSError("MCP process retirement unavailable")
    return group


def retire_mcp_cgroup(group):
    deadline = time.monotonic() + MCP_STOP_TIMEOUT
    while True:
        try:
            (group / "cgroup.kill").write_text("1")
            group.rmdir()
            return
        except FileNotFoundError:
            # A removed cgroup cannot contain a live process.
            return
        except OSError as error:
            if error.errno not in (errno.EBUSY, errno.ENOTEMPTY) or time.monotonic() >= deadline:
                raise
            time.sleep(0.02)


def supervise_mcp(spec):
    """Keep a reaping parent outside the workload cgroup and own its entire leaf."""
    received = None

    def stop(number, _frame):
        nonlocal received
        received = number

    with contextlib.ExitStack() as cleanup:
        for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
            cleanup.callback(signal.signal, number, signal.signal(number, stop))
        group = create_mcp_cgroup()
        process = None
        try:
            if received is not None:
                return 128 + received
            argv = [*RUNC, "exec", "--cgroup", group.name, "--process", f"/proc/self/fd/{spec}", CONTAINER]
            # Keep the runtime in its own group so canceling the outer guest exec
            # wakes this supervisor before it can lose the workload's descendants.
            process = subprocess.Popen(argv, pass_fds=(spec,), stderr=subprocess.DEVNULL, start_new_session=True)
            started = False
            deadline = time.monotonic() + MCP_START_TIMEOUT
            while received is None:
                code = process.poll()
                if code is not None:
                    return code if code >= 0 else 128 - code
                if not started:
                    started = "populated 1" in (group / "cgroup.events").read_text().splitlines()
                    if not started and time.monotonic() >= deadline:
                        return 124
                time.sleep(0.05)
            return 128 + received
        finally:
            running = process is not None and process.poll() is None
            try:
                if running:
                    with contextlib.suppress(ProcessLookupError):
                        os.killpg(process.pid, signal.SIGKILL)
            finally:
                try:
                    # Even a stalled runc wait must not delay stopping the MCP
                    # descendants or leave an empty cgroup available for a late join.
                    retire_mcp_cgroup(group)
                finally:
                    if running:
                        process.wait(timeout=MCP_STOP_TIMEOUT)


def exec_running_workload(argv, tty, *, workdir=None, variables=None):
    bundle = workload_bundle()
    if bundle is None:
        raise SystemExit("capsem: no container workload is running in this session")
    spec = process_spec(bundle, argv, tty, workdir=workdir, variables=variables)
    runc = exec_argv(f"/proc/self/fd/{spec}")
    if tty:
        raise SystemExit(enter_terminal(runc, pass_fds=(spec,)))
    os.execvp(runc[0], runc)


def process_spec(bundle, argv, tty, *, workdir=None, variables=None):
    """A descriptor runc inherits holding the exec's process spec, from the
    running workload's `bundle`: a memfd, so nothing is written to disk and
    nothing is left to clean up."""
    config = json.loads((bundle / "config.json").read_text())
    encoded = json.dumps(exec_process(config, argv, tty, workdir=workdir, variables=variables)).encode()
    spec = os.memfd_create("capsem-exec", 0)
    try:
        with os.fdopen(spec, "wb", closefd=False) as stream:
            stream.write(encoded)
        os.set_inheritable(spec, True)
    except BaseException:
        os.close(spec)
        raise
    return spec


def window_size(fd):
    """(rows, cols) of the terminal on `fd`, or None when it is not one."""
    try:
        rows, cols, _, _ = struct.unpack("HHHH", fcntl.ioctl(fd, termios.TIOCGWINSZ, b"\0" * 8))
    except OSError:
        return None
    return rows, cols


def attach_console():
    """The session terminal on the held console, in raw mode, its window size
    following the terminal's. Returns when the workload exits."""
    keys, screen = sys.stdin.fileno(), sys.stdout.fileno()
    saved = termios.tcgetattr(keys) if os.isatty(keys) else None
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as console:
        console.connect(str(CONSOLE))

        transport = Relay(console, keys, screen)

        def resized(*_):
            size = window_size(keys)
            if size is not None:
                transport.resize(*size)

        previous = signal.signal(signal.SIGWINCH, resized)
        try:
            if saved is not None:
                tty.setraw(keys)
            resized()
            transport.run()
        finally:
            signal.signal(signal.SIGWINCH, previous)
            transport.close()
            if saved is not None:
                termios.tcsetattr(keys, termios.TCSADRAIN, saved)


def attach(bundle_of=workload_bundle, enter=enter_terminal, sleep=time.sleep, console=CONSOLE):
    """The session terminal, inside the workload, and never a VM shell.

    A detached workload runs on a terminal this launcher holds: the session
    terminal attaches to it, so opening the session shows the image's own
    command (an agent's TUI, a shell). An attached run has no held terminal,
    so the terminal enters the workload with a login shell instead. Either
    way it waits for the workload to run, and attaches again after it ends.
    Keyboard signals reach the workload through the raw terminal, so between
    attaches they must not end this loop instead.
    """
    for number in (signal.SIGINT, signal.SIGQUIT, signal.SIGTSTP):
        signal.signal(number, signal.SIG_IGN)
    waiting = False
    while True:
        bundle = bundle_of()
        if bundle is None:
            if not waiting:
                print("capsem: waiting for the workload to start", flush=True)
                waiting = True
            sleep(ATTACH_INTERVAL)
            continue
        waiting = False
        if console.exists():
            # It may have exited between the check and the connect.
            with contextlib.suppress(OSError):
                attach_console()
            print("\r\ncapsem: the workload exited; waiting for it to start again", flush=True)
            waiting = True
            sleep(ATTACH_INTERVAL)
            continue
        spec = process_spec(bundle, TERMINAL_SHELL, True)
        try:
            enter(exec_argv(f"/proc/self/fd/{spec}"), pass_fds=(spec,))
        finally:
            os.close(spec)
        print("capsem: the workload shell ended; entering it again", flush=True)
        sleep(ATTACH_INTERVAL)


def main():
    if sys.argv[1:] == ["--network-ready"]:
        network_ready(hook_pid(sys.stdin))
    elif sys.argv[1:] == ["--started"]:
        workload_started(Path(VM_WORKSPACE) / STAGE, hook_pid(sys.stdin))
    elif len(sys.argv) == 3 and sys.argv[1] == "--exec":
        exec_workload(sys.argv[2])
    elif sys.argv[1:] == ["--mcp-stdio"]:
        return exec_mcp_workload()
    elif sys.argv[1:] == ["--attach"]:
        attach()
    elif len(sys.argv) == 3 and sys.argv[1] == "--detached":
        # Nothing is attached: the workload runs on a terminal held here.
        return run(Path(sys.argv[2]), detached=True)
    else:
        return run(Path(sys.argv[1]))
    return None


if __name__ == "__main__":
    sys.exit(main())
