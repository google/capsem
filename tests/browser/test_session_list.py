"""The session list, in a real browser, when a session did not survive."""

from __future__ import annotations

import json
import os
import signal
import time

import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB
from helpers.service import vm_name
from playwright.sync_api import expect

from tests.browser.test_environment_editor import ORIGIN, desktop
from tests.ironbank.kingslanding.test_environment_startup import request

__all__ = ["desktop"]
pytestmark = pytest.mark.integration


def test_a_dead_session_says_why_and_is_deleted_only_when_confirmed(desktop):
    service, _, page = desktop
    name = vm_name("dead")
    vm = request(service, "POST", "/vms/create", {
        "name": name, "persistent": True, "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS})["id"]
    os.kill(request(service, "GET", f"/vms/{vm}/info")["pid"], signal.SIGKILL)
    deadline = time.monotonic() + 60
    while request(service, "GET", f"/vms/{vm}/info")["status"] != "Stopped":
        assert time.monotonic() < deadline, "the killed session never left the running state"
        time.sleep(0.1)

    page.goto(ORIGIN)
    row = page.get_by_role("row").filter(has_text=name)
    expect(row).to_contain_text("the VM owner was killed")

    def defunct(route) -> None:
        answer = route.fetch()
        status = answer.json()
        for listed in status["vms"]:
            listed.update(status="Defunct", available_actions=["delete"])
        route.fulfill(response=answer, body=json.dumps(status))

    page.context.route("**/status", defunct)
    page.get_by_role("button", name="Purge broken").click()
    dialog = page.get_by_role("dialog", name="Delete broken sessions")
    expect(dialog).to_contain_text(name)
    dialog.get_by_role("button", name="Cancel").click()
    assert [listed["id"] for listed in request(service, "GET", "/vms/list")["sandboxes"]] == [vm]

    page.get_by_role("button", name="Purge broken").click()
    dialog.get_by_role("button", name="Delete").click()
    expect(row).to_have_count(0)
    assert request(service, "GET", "/vms/list")["sandboxes"] == []


@pytest.mark.parametrize("answer", ["Cancel", "Delete"])
def test_enter_gives_the_answer_that_has_the_focus(desktop, answer):
    """Enter used to confirm from anywhere in the dialog, Cancel included."""
    service, _, page = desktop
    name = vm_name("keyboard")
    vm = request(service, "POST", "/vms/create", {
        "name": name, "persistent": True, "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS})["id"]
    deletions = []
    page.on("request", lambda sent: deletions.append(sent.url) if sent.method == "DELETE" else None)
    page.goto(ORIGIN)
    page.get_by_role("row").filter(has_text=name).get_by_role("button", name="Delete").press("Enter")
    dialog = page.get_by_role("dialog", name="Delete session")
    # The safe answer has the focus, so a second Enter deletes nothing.
    expect(dialog.get_by_role("button", name="Cancel")).to_be_focused()
    dialog.get_by_role("button", name=answer).press("Enter")
    expect(dialog).to_have_count(0)
    # A deletion takes a while: what the page asked for is known at once.
    with page.expect_response("**/status"):
        pass
    assert len(deletions) == (0 if answer == "Cancel" else 1), deletions
    expect(page.get_by_role("row").filter(has_text=name)).to_have_count(1 if answer == "Cancel" else 0)
    listed = [row["id"] for row in request(service, "GET", "/vms/list")["sandboxes"]]
    assert listed == ([vm] if answer == "Cancel" else [])
