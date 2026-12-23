"""Shared route-matrix assertions for the settings-scope UI/API surfaces.

Assets and plugins are answered once for the whole service: policy is
the built-in defaults, the user's settings.toml and the corp config.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

RETIRED_GLOBAL_MCP_ROUTES = (
    ("GET", "/mcp/info"),
    ("GET", "/mcp/default/info"),
    ("PATCH", "/mcp/default/edit"),
    ("GET", "/mcp/servers/list"),
    ("GET", "/mcp/servers/local/tools/list"),
    ("POST", "/mcp/servers/local/refresh"),
    ("POST", "/mcp/servers/local/tools/echo/call"),
    ("PATCH", "/mcp/servers/local/tools/echo/edit"),
    ("GET", "/mcp/policy"),
    ("GET", "/mcp/servers"),
    ("GET", "/mcp/tools"),
    ("POST", "/mcp/tools/refresh"),
    ("POST", "/mcp/tools/local__echo/approve"),
    ("POST", "/mcp/tools/local__echo/call"),
)

VM_MCP_SERVER_FIELDS = {"name", "kind", "enabled", "connected", "tool_count"}
VM_MCP_TOOL_FIELDS = {"namespaced_name", "original_name", "description", "input_schema", "annotations", "definition_digest", "definition_pin"}

CREDENTIAL_BROKER_KEYS = frozenset({"plugin_id", "store", "inventory", "grants", "corp_constraints"})


@dataclass(frozen=True)
class RouteSpec:
    method: str
    path: str
    body: dict[str, Any] | None
    required_keys: frozenset[str]
    response_kind: type


def settings_route_specs() -> list[RouteSpec]:
    return [
        RouteSpec(
            "GET",
            "/assets/status",
            None,
            frozenset({"ready", "downloading", "current_arch", "assets", "errors", "manifest"}),
            dict,
        ),
        RouteSpec("GET", "/plugins/list", None, frozenset({"plugins"}), dict),
        RouteSpec(
            "GET",
            "/plugins/credential_broker/credentials/info",
            None,
            CREDENTIAL_BROKER_KEYS,
            dict,
        ),
        RouteSpec(
            "POST",
            "/plugins/credential_broker/credentials/reload",
            {},
            CREDENTIAL_BROKER_KEYS,
            dict,
        ),
    ]


def assert_payload_contract(spec: RouteSpec, payload: Any) -> None:
    assert isinstance(payload, spec.response_kind), (spec.path, payload)
    if isinstance(payload, dict):
        assert "error" not in payload, (spec.path, payload)
        assert spec.required_keys <= set(payload), (spec.path, payload)
    else:
        assert not spec.required_keys, spec


def assert_settings_route_matrix(request: Callable[[RouteSpec], Any]) -> None:
    for spec in settings_route_specs():
        assert_payload_contract(spec, request(spec))
