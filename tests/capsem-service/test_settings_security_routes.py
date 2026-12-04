"""Settings-scope security route contract.

These routes are the UI/TUI contract for plugin configuration,
answered from the built-in defaults, settings.toml and the corp config. Retired
policy, approval, and plugin-man surfaces must stay burned.
"""

from __future__ import annotations

import json
from typing import Any

from helpers.service import ServiceInstance


def _status(client: Any, method: str, path: str, body: dict | None = None) -> tuple[int, Any]:
    return client.call_json(method, path, body, timeout=30)


def test_settings_security_routes_expose_single_contract() -> None:
    service = ServiceInstance()
    service.start()
    try:
        plugins = service.client().get("/plugins/list")
    finally:
        service.stop()

    assert set(plugins) == {"plugins"}
    assert {plugin["id"] for plugin in plugins["plugins"]} == {
        "credential_broker",
        "dummy_post_allow",
        "dummy_pre_eicar",
        "log_sanitizer",
        "pii_filter",
        "secret_exfiltration",
        "utf8_guard",
    }
    assert all(plugin["name"] and plugin["description"] for plugin in plugins["plugins"])
    assert all("scope" not in plugin for plugin in plugins["plugins"])
    assert all(plugin["stage"] in {"preprocess", "postprocess", "logging"} for plugin in plugins["plugins"])
    assert all(plugin["config"]["mode"] in {"allow", "ask", "block", "rewrite", "disable"} for plugin in plugins["plugins"])
    assert all("man" not in json.dumps(plugin).lower() for plugin in plugins["plugins"])

def test_retired_security_routes_stay_burned(client: Any) -> None:
    for method, path in (
        ("GET", "/plugins/info"),
        ("GET", "/plugins/credential_broker/man"),
        ("PUT", "/mcp/servers/local/edit"),
        ("DELETE", "/mcp/servers/local/delete"),
        ("GET", "/mcp/policy"),
        ("GET", "/mcp/tools"),
    ):
        status, payload = _status(client, method, path)
        assert status in {404, 405}, (path, status, payload)
