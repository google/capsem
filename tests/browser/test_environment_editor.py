"""The environment editor and its approvals, in a real browser, by keyboard.

The built web app talks to a real gateway and service. Only its desktop shell
is replaced: the page is served under the one origin the gateway trusts, and a
stub answers the shell's request for the gateway's address and token.
"""

from __future__ import annotations

import contextlib
import json
import mimetypes
import uuid
from pathlib import Path

import pytest
from helpers.gateway import TcpHttpClient
from helpers.service import ServiceInstance, vm_name
from helpers.service_gateway import ServiceGateway
from playwright.sync_api import expect, sync_playwright

from tests.ironbank.kingslanding.test_environment_approval import delegate
from tests.ironbank.kingslanding.test_environment_startup import create, request, save

pytestmark = pytest.mark.integration

DIST = Path(__file__).resolve().parents[2] / "web/app/dist"
ORIGIN = "http://127.0.0.1:19222"
#: The editor's own element; the dialog it opens from only has the role.
EDITOR = "dialog[open]"
FOCUSED = """() => {
  const element = document.activeElement;
  if (!element || element === document.body) return '';
  return (element.getAttribute('aria-label') || element.labels?.[0]?.textContent || element.textContent).trim();
}"""


def _serve(route) -> None:
    """Every request to the page's origin, so none reaches a real gateway."""
    path = DIST / route.request.url.removeprefix(ORIGIN).split("?")[0].lstrip("/")
    path = path / "index.html" if path.is_dir() else path
    if not path.is_file():
        route.fulfill(status=404)
        return
    route.fulfill(
        body=path.read_bytes(),
        content_type=mimetypes.guess_type(path.name)[0] or "application/octet-stream",
    )


@pytest.fixture
def desktop():
    """A service with no image catalog to fetch, and its app in a browser."""
    assert (DIST / "index.html").is_file(), "build the web app first: pnpm --dir web/app run build"
    service = ServiceInstance(isolated_corp_config=True)
    (service.home_dir / "settings.toml").write_text("[images]\ncatalog = false\n")
    try:
        service.start()
        gateway = ServiceGateway(service)
        gateway.start()
        connection = json.dumps({"gatewayUrl": gateway.base_url, "token": gateway.token})
        with sync_playwright() as playwright:
            # Chromium cannot tell that the page it was handed came from here.
            browser = playwright.chromium.launch(args=["--disable-features=LocalNetworkAccessChecks"])
            page = browser.new_page(viewport={"width": 1280, "height": 900})
            page.context.route(f"{ORIGIN}/**", _serve)
            page.add_init_script(
                "window.__TAURI_INTERNALS__ = {invoke: async command => "
                f"command === 'get_gateway_connection' ? {connection} : "
                "command === 'take_deep_links' ? [] : null};"
            )
            yield service, gateway, page
            browser.close()
    finally:
        try:
            if service.proc is not None:
                for row in service.client().get("/vms/list")["sandboxes"]:
                    service.client().delete(f"/vms/{row['id']}/delete", timeout=60)
        finally:
            service.stop()


def tab_to(page, label: str) -> None:
    """Press Tab until `label` has the focus: a control Tab misses is a failure."""
    passed = []
    for _ in range(60):
        page.keyboard.press("Tab")
        passed.append(page.evaluate(FOCUSED))
        if label in passed[-1]:
            return
    raise AssertionError(f"Tab never reached {label!r}: {passed}")


def press(page, label: str) -> None:
    tab_to(page, label)
    page.keyboard.press("Enter")


def open_editor(page) -> None:
    page.goto(ORIGIN)
    expect(page.get_by_role("button", name="Saved environments")).to_be_visible()
    press(page, "Saved environments")
    expect(page.get_by_role("button", name="Edit keyboard")).to_be_visible()
    press(page, "Edit keyboard")
    expect(page.get_by_role("textbox", name="Description")).to_have_value("saved")


def describe(page, text: str) -> None:
    tab_to(page, "Description")
    page.keyboard.press("Control+A")
    page.keyboard.type(text)


def saved_specification(service, reference) -> dict:
    return request(service, "GET", f"/environments/{reference['environment_id']}/info")["document"]["specification"]


def test_an_environment_is_edited_reviewed_and_saved_by_keyboard(desktop):
    service, _, page = desktop
    reference = save(service, {"name": "keyboard", "description": "saved"})
    open_editor(page)
    describe(page, "edited")
    press(page, "Package access")
    expect(page.get_by_role("checkbox", name="npm")).to_be_visible()
    tab_to(page, "Enable package registry reads")
    page.keyboard.press("Space")
    tab_to(page, "npm")
    page.keyboard.press("Space")
    press(page, "Review changes")
    changed = page.get_by_role("region", name="Changed settings")
    expect(changed.get_by_role("heading")).to_have_text(["Description", "Package access"])
    assert saved_specification(service, reference)["description"] == "saved"

    tab_to(page, "Reason for saving")
    page.keyboard.type("allow npm")
    press(page, "Save environment")
    expect(page.get_by_text("Saved revision")).to_be_visible()
    specification = saved_specification(service, reference)
    assert specification["description"] == "edited"
    assert specification["packages"] == {"allows_package_manager": True, "registries": ["npm"]}

    press(page, "Done")
    expect(page.locator(EDITOR)).to_have_count(0)
    # Back where the edit started, not at the top of the page.
    expect(page.get_by_role("button", name="Edit keyboard")).to_be_focused()


@pytest.mark.parametrize("leave", ["Escape", "Close environment editor", "Cancel"])
def test_an_unsaved_edit_is_never_dropped_without_asking(desktop, leave):
    service, _, page = desktop
    save(service, {"name": "keyboard", "description": "saved"})

    def try_to_leave():
        if leave == "Escape":
            page.keyboard.press("Escape")
        else:
            press(page, leave)

    open_editor(page)
    try_to_leave()
    expect(page.locator(EDITOR)).to_have_count(0)

    open_editor(page)
    describe(page, "an hour of work")
    description = page.get_by_role("textbox", name="Description")
    try_to_leave()
    expect(page.get_by_role("alertdialog", name="Discard your changes?")).to_be_visible()
    # Repeating the key that asked must not answer the question.
    page.keyboard.press("Escape")
    expect(page.get_by_role("alertdialog")).to_have_count(0)
    expect(description).to_have_value("an hour of work")

    try_to_leave()
    press(page, "Discard changes")
    expect(page.locator(EDITOR)).to_have_count(0)


def test_a_change_an_agent_proposes_is_approved_by_keyboard(desktop):
    service, gateway, page = desktop
    reference = save(service, {"name": "keyboard", "description": "saved"})
    vm = create(service, reference, vm_name("keyboard"))
    binding = request(service, "GET", f"/vms/{vm}/info")["environment"]
    with (
        contextlib.closing(TcpHttpClient(gateway.base_url, gateway.token)) as operator,
        contextlib.closing(delegate(operator, gateway, vm, binding["owner_generation"])) as agent,
    ):
        page.goto(ORIGIN)
        status, proposal = agent.call_json("POST", f"/environments/{reference['environment_id']}/changes", {
            "request_id": str(uuid.uuid4()),
            "base_revision_id": reference["revision_id"],
            "specification": {"name": "keyboard", "description": "proposed"},
            "reason": "the agent's reason",
        })
        assert status == 200 and proposal["decision"] == "pending", proposal
        expect(page.get_by_role("button", name="Review environment changes (1)")).to_be_visible()
        press(page, "Review environment changes")
        expect(page.get_by_text("the agent's reason")).to_be_visible()
        expect(page.get_by_role("region", name="Changed configuration")).to_contain_text("proposed")
        approve = page.get_by_role("button", name="Approve fork")
        expect(approve).to_be_disabled()
        tab_to(page, "Decision reason")
        page.keyboard.type("reviewed")
        press(page, "Approve fork")
        expect(page.get_by_text("Decision approved · Application applied")).to_be_visible()
    applied = request(service, "GET", f"/vms/{vm}/info")["environment"]
    assert applied["boot"] == reference and applied["live_policy"] == applied["desired"] != reference
    assert saved_specification(service, applied["desired"])["description"] == "proposed"
    assert saved_specification(service, reference)["description"] == "saved"
