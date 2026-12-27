"""A file edited on the host is current in the next command the guest runs.

The guest may reuse a file's size and times for a few milliseconds, because
nothing tells it about host edits. Starting a command takes far longer. A guest
process that never stops reading the attributes keeps them as fresh, and so as
likely to be reused, as they can be.
"""

import sys

import pytest
from helpers.service import exec_output_text, vm_session_dir

pytestmark = [
    pytest.mark.isolation,
    pytest.mark.skipif(sys.platform != "linux", reason="covers the KVM VirtioFS device"),
]

WATCH = """echo first > /root/shared
nohup python3 -c 'import os
while True: os.stat("/root/shared")' >/dev/null 2>&1 &"""


def test_the_next_command_sees_a_host_edit(multi_vm_env):
    client, vm, _, tmp_dir = multi_vm_env

    def run(command: str) -> str:
        body = {"command": command, "timeout_secs": 60}
        return exec_output_text(client.post(f"/vms/{vm}/exec", body, timeout=65))

    run(WATCH)
    shared = next(vm_session_dir(tmp_dir, client, vm).rglob("workspace/shared"))
    for length in range(1, 400, 20):
        shared.write_text("x" * length)
        assert run("cat /root/shared").strip() == "x" * length
    for length in range(400, 1, -20):
        shared.write_text("y" * length)
        assert run("cat /root/shared").strip() == "y" * length
