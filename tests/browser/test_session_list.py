"""The session list, in a real browser, by keyboard."""

from __future__ import annotations

import pytest
from helpers.constants import DEFAULT_CPUS, DEFAULT_RAM_MB
from helpers.service import vm_name
from playwright.sync_api import expect

from tests.browser.test_environment_editor import ORIGIN, desktop
from tests.ironbank.kingslanding.test_environment_startup import request

__all__ = ["desktop"]
pytestmark = pytest.mark.integration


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
