"""pip works from the first command, and what it installs stays installed."""

import textwrap

import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB
from helpers.service import exec_output_text, vm_name, wait_exec_ready

pytestmark = pytest.mark.integration

#: A wheel is a zip with metadata; building it here needs no package index.
INSTALL_LOCAL_WHEEL = textwrap.dedent("""\
    set -e
    mkdir -p /root/wheel && cd /root/wheel
    python3 - <<'PY'
    import zipfile
    info = "capsem_probe-1.0.dist-info/"
    with zipfile.ZipFile("capsem_probe-1.0-py3-none-any.whl", "w") as wheel:
        wheel.writestr("capsem_probe.py", "ANSWER = 'installed'\\n")
        wheel.writestr(info + "METADATA", "Metadata-Version: 2.1\\nName: capsem-probe\\nVersion: 1.0\\n")
        wheel.writestr(info + "WHEEL", "Wheel-Version: 1.0\\nRoot-Is-Purelib: true\\nTag: py3-none-any\\n")
        wheel.writestr(info + "RECORD", "")
    PY
    pip install --no-index ./capsem_probe-1.0-py3-none-any.whl
""")


def test_pip_installs_in_the_first_command_and_survives_a_stop(service_env):
    client, name = service_env.client(), vm_name("pip")
    client.post("/vms/create", {
        "name": name, "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS, "persistent": True,
    })
    try:
        installed = client.post(f"/vms/{name}/exec", {"command": INSTALL_LOCAL_WHEEL}, timeout=90)
        assert installed["exit_code"] == 0, installed
        client.post(f"/vms/{name}/stop", {}, timeout=60)
        client.post(f"/vms/{name}/resume", {}, timeout=60)
        assert wait_exec_ready(client, name)
        found = client.post(f"/vms/{name}/exec", {
            "command": "python3 -c 'import capsem_probe; print(capsem_probe.ANSWER)'",
        })
        assert exec_output_text(found).strip() == "installed", found
    finally:
        client.delete(f"/vms/{name}/delete")
