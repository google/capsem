"""The global MCP surface is retired and live discovery requires a sandbox."""

import uuid

import pytest
from helpers.route_matrix import RETIRED_GLOBAL_MCP_ROUTES

pytestmark = pytest.mark.integration


@pytest.mark.parametrize(("method", "path"), RETIRED_GLOBAL_MCP_ROUTES)
def test_global_mcp_routes_are_absent(client, service_env, method, path):
    settings = service_env.home_dir / "settings.toml"
    before = settings.read_bytes() if settings.exists() else None
    status, payload = client.call_json(method, path, None if method == "GET" else {})
    assert status == 404, (method, path, status, payload)
    assert (settings.read_bytes() if settings.exists() else None) == before


def test_mcp_inventory_refresh_and_call_require_the_requested_sandbox(client):
    vm_id = str(uuid.uuid4())
    for method, suffix in [
        ("GET", ""), ("GET", "/local/tools"), ("POST", "/local/refresh"), ("POST", "/local/tools/echo/call"),
    ]:
        path = f"/vms/{vm_id}/mcps{suffix}"
        status, payload = client.call_json(method, path, None if method == "GET" else {})
        assert status == 404 and payload["code"] == "vm_not_found", (path, status, payload)
        assert payload["vm_id"] == vm_id
