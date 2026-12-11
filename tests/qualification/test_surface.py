"""Graphical images must start a real window with Chromium's sandbox enabled."""

import json
import shlex
from pathlib import Path
from urllib.parse import quote

import pytest
from helpers.image_session import workload_exec
from playwright.sync_api import sync_playwright

from tests.ironbank.kingslanding.test_run import wait_for

pytestmark = [pytest.mark.integration, pytest.mark.capability("surface")]
PROBE = Path(__file__).with_name("surface_probe.py").read_text()
DPI_PROBE = Path(__file__).with_name("surface_dpi_probe.py").read_text()


@pytest.fixture
def browser_page():
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch()
        try:
            yield browser.new_page()
        finally:
            browser.close()


def test_graphical_application_has_a_window_and_namespace_sandbox(
    service, candidate, session, tmp_path, browser_page
):
    client = service.client()
    labels = candidate.config["Labels"]
    assert labels["org.capsem.surface"] == "xpra"
    surface = {}

    def surface_granted():
        surface.update(client.get(f"/vms/{session}/container").get("surface") or {})
        return bool(surface.get("exposure_id"))

    wait_for(surface_granted, "graphical surface exposure", timeout=60)
    assert surface["kind"] == "xpra", surface
    port = int(labels["org.capsem.surface.port"])
    assert surface["port"] == port, surface

    # Xpra starts the application after a viewer connects. Open the same
    # scoped preview the desktop opens so the test exercises that handshake.
    listen_probe = f'import socket; socket.create_connection(("127.0.0.1", {port}), 1).close()'

    def xpra_listening():
        result = workload_exec(client, session, f"python3 -c {shlex.quote(listen_probe)}")
        return result.get("exit_code") == 0

    wait_for(xpra_listening, "Xpra listener in the workload", timeout=120)
    gateway = (service.tmp_dir / "gateway.port").read_text().strip()
    token = (service.tmp_dir / "gateway.token").read_text().strip()
    launcher = f"http://127.0.0.1:{gateway}/vms/{session}/surface/"
    minted = browser_page.request.post(
        f"{launcher}session", headers={"Authorization": f"Bearer {token}"}
    )
    assert minted.ok, f"surface session returned HTTP {minted.status}"
    bootstrap = quote(json.dumps(minted.json()), safe="")
    browser_page.goto(f"{launcher}#{bootstrap}")
    browser_page.wait_for_url(f"http://{surface['exposure_id']}.localhost:*/_capsem/surface/**")

    evidence = {}

    def window_ready():
        result = workload_exec(client, session, f"python3 -c {shlex.quote(PROBE)}")
        assert result.get("exit_code") == 0, result
        evidence.update(json.loads(result["stdout_text"]))
        (tmp_path / "graphical-surface.json").write_text(json.dumps(evidence, indent=2))
        return any(candidate.expect["window_title"].casefold() in title.casefold()
                   for title in evidence["window_titles"])

    wait_for(window_ready, f"{candidate.name} graphical window", timeout=120)
    processes = evidence["processes"]
    assert processes, evidence
    assert not any(row["sandbox_disabled"] for row in processes), evidence
    # Electron can retain the zygote argv in a forked renderer; do not infer
    # renderer identity from --type alone. Require its namespace sandbox and
    # a real application window, with seccomp/no_new_privs on every observed process.
    assert any(row["kind"] == "zygote" and len(row["nspid"]) > 1 for row in processes), evidence
    assert all(row["seccomp"] == "2" and row["no_new_privs"] == "1" for row in processes), evidence
    displays = evidence["display_processes"]
    assert displays and all(Path(row["binary"]).name == "Xorg" for row in displays), evidence
    assert all(row["uid"] != 0 and not row["setuid"] and row["seccomp"] == "2"
               and row["no_new_privs"] == "1" for row in displays), evidence
    assert evidence["display_dimensions"]["depth"] == 24, evidence
    dpi = workload_exec(client, session, f"python3 -c {shlex.quote(DPI_PROBE)}")
    assert dpi.get("exit_code") == 0, dpi
