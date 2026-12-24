"""Compare PID1 with the command and interpreter the candidate image declares."""

import shlex
import time

from helpers.image_session import workload_exec


def is_packaged_native(program, package, resolved):
    """Whether `program` is the native program an npm launcher replaces itself with.

    `package` is the launcher's own installed package; its platform binaries are
    dependencies inside it, under the launcher's name.
    """
    name = resolved.rsplit("/", 1)[-1]
    return (
        bool(package)
        and program.startswith(f"{package}/node_modules/")
        and ".." not in program.split("/")
        and program.rsplit("/", 1)[-1] == name
    )


def npm_package(target):
    """The npm package directory holding `target`, or None outside one."""
    before, marker, after = target.rpartition("/node_modules/")
    parts = after.split("/")
    depth = 2 if after.startswith("@") else 1
    return before + marker + "/".join(parts[:depth]) if marker and len(parts) > depth else None


def command_matches(command, resolved, header, actual, package=None):
    if not command:
        return False
    if actual in (command, [resolved, *command[1:]]):
        return True
    # The base-owned GUI launcher execs this exact private-bus delegation,
    # retaining its own resolved path and every image argument ($0/$@).
    if (
        command[0] in ("capsem-gui", "/usr/local/bin/capsem-gui")
        and resolved == "/usr/local/bin/capsem-gui"
        and actual == ["dbus-run-session", "--", resolved, *command[1:]]
    ):
        return True
    first_line = header.splitlines()[0] if header else ""
    if not first_line.startswith("#!"):
        return False
    words = first_line[2:].strip().split(maxsplit=1)
    if not words:
        return False
    interpreter, optional = words[0], words[1] if len(words) == 2 else ""
    if interpreter.rsplit("/", 1)[-1] == "env":
        if optional.startswith("-S "):
            try:
                prefix = shlex.split(optional[3:])
            except ValueError:
                return False
        elif optional and not optional.startswith("-"):
            prefix = [optional]
        else:
            return False
        if not prefix or prefix[0].startswith("-"):
            return False
    else:
        prefix = [interpreter, *([optional] if optional else [])]
    if prefix == ["node"] and actual[1:] == command[1:] and is_packaged_native(actual[0], package, resolved):
        return True
    return actual == [*prefix, resolved, *command[1:]]


def startup_arguments(client, vm_id, wait_seconds=10):
    """PID1's arguments. Linux shows none for the instant a program replaces
    itself with another, as an npm launcher does right after a resume."""
    deadline = time.monotonic() + wait_seconds
    while True:
        result = workload_exec(client, vm_id, "tr '\\0' '\\n' < /proc/1/cmdline")
        assert result.get("exit_code") == 0, result
        actual = result["stdout_text"].splitlines()
        if actual or time.monotonic() >= deadline:
            assert actual, "PID1 never showed a command"
            return actual
        time.sleep(0.2)


def assert_image_command(client, vm_id, candidate):
    actual = startup_arguments(client, vm_id)
    if candidate.command and actual == candidate.command:
        return
    assert candidate.command, "the candidate must declare its own startup command"
    resolved = workload_exec(client, vm_id, f"command -v {shlex.quote(candidate.command[0])}")
    assert resolved.get("exit_code") == 0, resolved
    path = resolved["stdout_text"].strip()
    assert path and "\n" not in path, resolved
    if command_matches(candidate.command, path, "", actual):
        return
    # Bound the read to the kernel's script-header limit; never emit a binary
    # or entire CLI launcher just to identify its interpreter.
    header = workload_exec(client, vm_id, f"head -c 256 {shlex.quote(path)}")
    assert header.get("exit_code") == 0, header
    target = workload_exec(client, vm_id, f"readlink -f {shlex.quote(path)}")
    assert target.get("exit_code") == 0, target
    package = npm_package(target["stdout_text"].strip())
    assert command_matches(candidate.command, path, header["stdout_text"], actual, package), (
        candidate.command,
        path,
        header["stdout_text"].splitlines()[:1],
        actual,
    )
