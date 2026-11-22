"""Ironbank black-box MCP ledger tests: settings-configured servers, packed npm host."""

from __future__ import annotations

import json
import os
import re
import shlex
import sqlite3
import time
import uuid
from contextlib import contextmanager, suppress

import pytest
from helpers.body_archive import security_payload
from helpers.constants import (
    ASSETS_DIR,
    DEFAULT_CPUS,
    DEFAULT_RAM_MB,
    EXEC_READY_TIMEOUT,
)
from helpers.delegated_access import delegated_vm_access
from helpers.gateway import TcpHttpClient
from helpers.mock_server import MOCK_SERVER_BINARY, start_mock_server, stop_process
from helpers.npm_mcp import packed_npm_mcp, structured
from helpers.service import (
    ServiceInstance,
    exec_output_text,
    vm_name,
    vm_session_db_path,
    wait_exec_ready,
)
from helpers.service_gateway import ServiceGateway
from helpers.session_ledger import open_session_ledger
from ironbank.approval_fixture import resolve_original_operation

from tests.ironbank.kingslanding.test_environment_startup import (
    request as environment_request,
)

pytestmark = pytest.mark.integration

EXPECTED_MCP_SERVER_FIELDS = {
    "name",
    "url",
    "has_auth_credential",
    "custom_header_count",
    "source",
    "enabled",
    "running",
    "tool_count",
    "is_stdio",
}

EXPECTED_MCP_TOOL_FIELDS = {
    "namespaced_name",
    "original_name",
    "description",
    "server_name",
    "annotations",
    "pin_hash",
    "pin_changed",
    "permission_action",
    "permission_source",
}


@contextmanager
def _connect_session_db(service: ServiceInstance, client, session_id: str):
    db_path = vm_session_db_path(service.tmp_dir, client, session_id)
    conn = open_session_ledger(db_path)
    conn.row_factory = sqlite3.Row
    try:
        yield conn
    finally:
        conn.close()


def _eventually(query, predicate, timeout: float = 5.0):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = query()
        if predicate(last):
            return last
        time.sleep(0.1)
    assert predicate(last), f"condition not met before timeout; last={last!r}"
    return last


def _rows(conn: sqlite3.Connection, sql: str, params: tuple = ()) -> list[sqlite3.Row]:
    return conn.execute(sql, params).fetchall()


def _assert_event_id(value: object) -> None:
    assert isinstance(value, str)
    assert re.fullmatch(r"[0-9a-f]{12}", value), value


def _guest_mcp_command(method: str, params: dict) -> str:
    messages = [
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "transport-proof", "version": "1"},
            },
        },
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": method, "params": params},
    ]
    payload = "\n".join(json.dumps(message) for message in messages) + "\n"
    return f"printf '%s' {shlex.quote(payload)} | /run/capsem-mcp-server"


def _mcp_exec_reply(result):
    assert result["exit_code"] == 0, result
    replies = [json.loads(line) for line in exec_output_text(result).splitlines() if line.strip()]
    return next(reply for reply in replies if reply.get("id") == 2)


def _guest_mcp_call(client, vm_id: str, params: dict):
    return _mcp_exec_reply(client.post(
        f"/vms/{vm_id}/exec",
        {"target": "vm", "command": _guest_mcp_command("tools/call", params), "timeout_secs": 30},
        timeout=60,
    ))


def _host_vm_mcp(mcp, vm_id: str, method: str, params: dict):
    result = structured(mcp.call_tool("capsem_exec", {
        "vm_id": vm_id, "command": _guest_mcp_command(method, params), "timeout_secs": 30,
    }))
    return _mcp_exec_reply(result)


def test_packed_host_mcp_refreshes_and_calls_a_tool_in_its_scoped_vm():
    service = ServiceInstance(isolated_corp_config=True)
    try:
        service.start()
        client = service.client()
        saved = environment_request(service, "POST", "/environments/create", {
            "request_id": str(uuid.uuid4()),
            "reason": "Allow the built-in echo fixture",
            "specification": {"name": "scoped-host-echo", "mcps": {"permissions": {
                "local": {"default": "block", "tools": {"echo": "allow"}},
            }}},
        })
        assert saved["application"] == "applied", saved
        vm_id = environment_request(service, "POST", "/vms/create", {
            "name": vm_name("scoped-host-echo"), "environment": saved["result"],
            "ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS,
        })["id"]
        assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
        with delegated_vm_access(service, client, vm_id, operations=("inspect", "execute")) as access, packed_npm_mcp(
            gateway_url=access.gateway_url, access_id=access.access_id, capability=access.capability,
        ) as mcp:
            inventory = environment_request(service, "GET", f"/vms/{vm_id}/mcps")
            assert structured(mcp.call_tool("capsem_mcp_servers", {"vm_id": vm_id})) == inventory
            listed = structured(mcp.call_tool("capsem_mcp_tool_list", {"vm_id": vm_id, "server_id": "local"}))
            assert listed == environment_request(service, "GET", f"/vms/{vm_id}/mcps/local/tools")
            matches = structured(mcp.call_tool("capsem_mcp_tool_search", {
                "vm_id": vm_id, "server_id": "local", "search": "ECHO",
            }))
            assert matches == {**listed, "tools": [tool for tool in listed["tools"] if tool["original_name"] == "echo"]}
            assert [tool["original_name"] for tool in matches["tools"]] == ["echo"]
            refreshed = structured(mcp.call_tool("capsem_mcp_refresh", {"vm_id": vm_id, "server_id": "local"}))
            assert refreshed == {
                "vm_id": vm_id, "owner_generation": inventory["owner_generation"], "server_id": "local",
            }
            result = mcp.call_tool("capsem_mcp_tool_call", {
                "vm_id": vm_id, "server_id": "local", "tool_id": "echo",
                "arguments": {"text": "packed host echo"},
            })
            assert result["content"] == [{"type": "text", "text": "packed host echo"}]
            rows = environment_request(service, "GET", f"/vms/{vm_id}/stats/detail")["tool_events"]
            assert any(row["tool_name"] == "local__echo" and row["process_name"] == f"agent:{access.access_id}"
                       for row in rows), rows
    finally:
        service.stop()


def test_oversized_external_mcp_response_is_refused_and_next_call_succeeds():
    """Real confined HTTP transport rejects excess without retry or truncation."""
    service = ServiceInstance(isolated_corp_config=True)
    mock_proc = None
    vm_id = None
    request_log = service.tmp_dir / "upstream.jsonl"
    try:
        mock_proc, ready = start_mock_server(request_log=request_log)
        (service.home_dir / "settings.toml").write_text(
            f'[[mcp.servers]]\nname = "fixture"\nurl = "{ready["base_url"]}/mcp"\nenabled = true\n',
            encoding="utf-8",
        )
        service.start()
        client = service.client()
        vm_id = client.post(
            "/vms/create",
            {
                "name": vm_name("mcp-transport"),
                "ram_mb": DEFAULT_RAM_MB,
                "cpus": DEFAULT_CPUS,
            },
            timeout=90,
        )["id"]
        assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
        client.post("/mcp/servers/fixture/refresh", timeout=30)

        def call(query: str, **extra):
            return _guest_mcp_call(
                client,
                vm_id,
                {
                    "name": "fixture__fixture_lookup",
                    "arguments": {"query": query, **extra},
                },
            )

        before = call("before")
        assert before["result"]["content"] == [
            {"type": "text", "text": "capsem-mock-server:mcp:fixture_lookup"}
        ], before
        oversized = call("oversized", response_bytes=2 * 1024 * 1024)
        assert "error" in oversized, oversized
        assert "transport limit" in oversized["error"]["message"], oversized
        assert "tool may already have run" in oversized["error"]["message"], oversized
        after = call("after")
        assert after["result"]["content"] == before["result"]["content"], after

        with _connect_session_db(service, client, vm_id) as conn:
            rows = _eventually(
                lambda: _rows(
                    conn,
                    """
                    SELECT event_id, decision, error_message, policy_action FROM tool_calls
                    WHERE origin = 'mcp' AND method = 'tools/call'
                      AND tool_name = 'fixture__fixture_lookup' ORDER BY id
                """,
                ),
                lambda rows: len(rows) == 3,
            )
            assert [row["decision"] for row in rows] == ["allowed", "error", "allowed"]
            assert all(row["policy_action"] == "allow" for row in rows)
            assert "transport limit" in rows[1]["error_message"]
            for row in rows:
                _assert_event_id(row["event_id"])
        requests = [json.loads(line) for line in request_log.read_text().splitlines()]
        calls = [
            json.loads(request["request_body"])
            for request in requests
            if request["path"] == "/mcp" and request.get("request_body")
        ]
        assert [
            request["params"]["arguments"]["query"]
            for request in calls
            if request.get("method") == "tools/call"
        ] == ["before", "oversized", "after"]
    finally:
        if vm_id is not None:
            with suppress(Exception):
                service.client().delete(f"/vms/{vm_id}/delete")
        service.stop()
        if mock_proc is not None:
            stop_process(mock_proc)


def test_saved_and_live_mcp_block_prevents_host_and_guest_dispatch():
    """A reviewed environment block governs both packed host and guest calls."""
    service = ServiceInstance(isolated_corp_config=True)
    mock_proc = None
    vm_id = None
    request_log = service.tmp_dir / "upstream.jsonl"
    settings = service.home_dir / "settings.toml"
    settings.write_text("[settings]\n", encoding="utf-8")
    settings_before = settings.read_bytes()
    (service.home_dir / "corp.toml").write_text(
        """[corp.rules.allow_mcp_permission_fixture]
name = "allow_mcp_permission_fixture"
action = "allow"
priority = -100
match = 'http.host == "127.0.0.1" && tcp.port == "3713"'
""",
        encoding="utf-8",
    )
    try:
        mock_proc, ready = start_mock_server(request_log=request_log)
        service.start()
        client = service.client()

        def specification(action):
            return {"name": "mcp-permission", "mcps": {"permissions": {
                "local": {"default": "allow", "tools": {"http_headers": action}},
            }}}

        saved = environment_request(service, "POST", "/environments/create", {
            "request_id": str(uuid.uuid4()), "specification": specification("block"),
            "reason": "Start with a reviewed built-in MCP tool block",
        })
        assert saved["application"] == "applied", saved
        boot_revision = saved["result"]
        current_revision = boot_revision
        environment_path = f"/environments/{boot_revision['environment_id']}"
        created = client.post(
            "/vms/create",
            {
                "name": vm_name("mcp-permission"),
                "ram_mb": DEFAULT_RAM_MB,
                "cpus": DEFAULT_CPUS,
                "environment": boot_revision,
            },
            timeout=90,
        )
        vm_id = created["id"]
        assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
        vm_path = f"/vms/{vm_id}"
        live = client.get(vm_path + "/info")["environment"]
        generation = live["owner_generation"]
        assert live["boot"] == live["live_policy"] == live["desired"] == boot_revision
        inventory = client.get(vm_path + "/mcps/local/tools")
        assert any(tool["namespaced_name"] == "local__http_headers" for tool in inventory["tools"])
        arguments = {"url": f"{ready['base_url']}/html/about", "method": "GET"}
        call = {
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "local__http_headers", "arguments": arguments},
        }

        def upstream_calls():
            return [
                json.loads(line)
                for line in request_log.read_text().splitlines()
                if json.loads(line)["path"] == "/html/about"
            ]

        def guest_call():
            return _guest_mcp_call(client, vm_id, call["params"])

        tool_rule_id = "environment.mcps.local.tool_0"

        def inspect_permission(action):
            rules = client.get(f"{environment_path}/rules/list?revision_id={current_revision['revision_id']}")
            assert rules["revision"] == current_revision
            rule = next(rule for rule in rules["access"] if rule["id"] == tool_rule_id)
            assert rule["action"] == action and rule["source"] == "environment_mcp", rule
            assert 'mcp.tool_call.name == "local__http_headers"' in rule["condition"], rule

        def apply_permission(action):
            nonlocal current_revision
            changed = environment_request(service, "POST", environment_path + "/changes", {
                "request_id": str(uuid.uuid4()), "base_revision_id": current_revision["revision_id"],
                "specification": specification(action), "reason": f"Review MCP tool permission {action}",
            })
            assert changed["application"] == "applied", changed
            revised = changed["result"]
            owner = client.get(vm_path + "/info")["environment"]
            assert owner["live_policy"] == owner["desired"] == current_revision, owner
            target = {"session_id": vm_id, "generation": generation, "base": current_revision}
            selection = {
                "base_revision_id": revised["revision_id"], "revision_id": revised["revision_id"], "targets": [target],
            }
            preview = environment_request(service, "POST", environment_path + "/apply/preview", selection)
            assert preview["targets"] == [{
                "target": target, "boot": boot_revision, "live_policy": current_revision,
                "live_changes": ["mcp_permissions"], "next_start_changes": [],
            }], preview
            applied = environment_request(service, "POST", environment_path + "/apply", {
                **selection, "request_id": str(uuid.uuid4()), "reason": "Apply the reviewed permission to this running sandbox",
            })
            assert applied["application"] == "applied", applied
            current_revision = revised
            owner = client.get(vm_path + "/info")["environment"]
            assert owner["owner_generation"] == generation and owner["boot"] == boot_revision, owner
            assert owner["live_policy"] == owner["desired"] == current_revision, owner
            inspect_permission(action)

        with delegated_vm_access(service, client, vm_id) as access, packed_npm_mcp(
            gateway_url=access.gateway_url, access_id=access.access_id, capability=access.capability,
        ) as mcp:

            def host_call(*, blocked=False):
                result = _host_vm_mcp(mcp, vm_id, "tools/call", call["params"])
                if blocked:
                    assert "error" in result, result
                    return None
                assert "error" not in result, result
                return result

            inspect_permission("block")
            host_call(blocked=True)
            assert "error" in guest_call()
            assert upstream_calls() == []

            apply_permission("allow")
            assert "Status: 200 OK" in host_call()["result"]["content"][0]["text"]
            assert len(upstream_calls()) == 1

            apply_permission("block")
            host_call(blocked=True)
            assert "error" in guest_call()
            assert len(upstream_calls()) == 1

            apply_permission("ask")
            gateway = ServiceGateway(service)
            gateway.start()
            operator_api = TcpHttpClient(gateway.base_url, gateway.token)
            agent_api = TcpHttpClient(gateway.base_url, access.bearer)

            def before_approval():
                assert len(upstream_calls()) == 1, "pending MCP call reached upstream"
                listing = operator_api.get(f"/vms/{vm_id}/security/asks")
                pending = [row for row in listing["requests"] if row["status"] == "pending"]
                assert len(pending) == 1
                forbidden = [
                    ("POST", f"/vms/{vm_id}/security/asks/{pending[0]['ask_id']}/resolve",
                     {"generation": listing["generation"], "decision": "approve"}),
                    ("POST", "/credentials/inject", {"provider": "openai", "value": "delegated-inject-must-never-store", "storage": "memory"}),
                    ("PATCH", "/settings/edit", {}),
                ]
                for method, path, body in forbidden:
                    status, _ = agent_api.call_json(method, path, body)
                    assert status == 403, (method, path, status)
                assert settings.read_bytes() == settings_before
                assert len(upstream_calls()) == 1

            try:
                approved, receipt = resolve_original_operation(
                    lambda: host_call(), operator_api, vm_id, "approve", before_approval, access.capability,
                )
                assert "Status: 200 OK" in approved["result"]["content"][0]["text"]
                assert len(upstream_calls()) == 2, "one approval must dispatch exactly once"
                assert client.delete(f"/agent-access/{access.access_id}") == {"success": True}
                revoked = mcp.request("tools/call", {"name": "capsem_exec", "arguments": {
                    "vm_id": vm_id, "command": "printf revoked-must-not-run", "timeout_secs": 5,
                }})
                assert revoked["result"]["isError"] is True
                assert revoked["result"]["structuredContent"] == {"error": {"kind": "http", "status": 401}}
                assert len(upstream_calls()) == 2
            finally:
                agent_api.close()
                operator_api.close()
                gateway.stop()

        with _connect_session_db(service, client, vm_id) as conn:
            rows = _eventually(
                lambda: _rows(
                    conn,
                    """
                SELECT event_id, decision FROM tool_calls
                WHERE origin = 'mcp' AND method = 'tools/call'
                  AND tool_name IN ('http_headers', 'local__http_headers')
                ORDER BY id
            """,
                ),
                lambda rows: len(rows) == 6,
            )
            assert [row["decision"] for row in rows] == [
                "denied",
                "denied",
                "allowed",
                "denied",
                "denied",
                "allowed",
            ]
            assert rows[-1]["event_id"] == receipt["event_id"]
            asks = _eventually(
                lambda: _rows(conn, "SELECT status,resolver,reason,event_id FROM security_ask_events WHERE ask_id=? ORDER BY id", (receipt["ask_id"],)),
                lambda records: len(records) == 2,
            )
            assert [row["status"] for row in asks] == ["pending", "approved"]
            assert asks[-1]["resolver"] == "operator"
            assert asks[-1]["reason"] == "human_decision"
            assert all(row["event_id"] == receipt["event_id"] for row in asks)
            for row in rows:
                _assert_event_id(row["event_id"])
                if row["decision"] == "denied":
                    rules = _rows(
                        conn,
                        "SELECT rule_id, rule_action FROM security_rule_events WHERE event_id = ?",
                        (row["event_id"],),
                    )
                    assert any(
                        rule["rule_id"]
                        == tool_rule_id
                        and rule["rule_action"] == "block"
                        for rule in rules
                    )
        logs = service.stop_and_read_log() + gateway.stop_and_read_log()
        assert access.capability not in logs
        assert "delegated-inject-must-never-store" not in logs
    finally:
        if vm_id is not None:
            with suppress(Exception):
                service.client().delete(f"/vms/{vm_id}/delete")
        service.stop()
        if mock_proc is not None:
            stop_process(mock_proc)


def test_mcp_call_pays_full_ledger_blackbox():
    assert MOCK_SERVER_BINARY.exists(), (
        f"{MOCK_SERVER_BINARY} missing; restore mock server"
    )
    assert ASSETS_DIR.exists(), f"{ASSETS_DIR} missing; build VM assets before Ironbank"

    service = ServiceInstance()
    mock_proc = None
    old_corp_config = os.environ.get("CAPSEM_CORP_CONFIG")
    session_id = vm_name("ironbank-mcp")
    vm_id: str | None = None
    try:
        corp_path = service.tmp_dir / "ironbank-mcp-corp.toml"
        corp_path.write_text(
            """
[corp.rules.allow_ironbank_mock_mcp_http]
name = "allow_ironbank_mock_mcp_http"
action = "allow"
priority = -100
detection_level = "informational"
reason = "Allow the hermetic Ironbank MCP fixture HTTP call."
match = 'http.host == "127.0.0.1" && tcp.port == "3713"'
""".lstrip(),
            encoding="utf-8",
        )
        os.environ["CAPSEM_CORP_CONFIG"] = str(corp_path)
        service.start()
        client = service.client()
        mock_proc, ready = start_mock_server()
        url = f"{ready['base_url']}/html/about"

        created = client.post(
            "/vms/create",
            {
                "name": session_id,
                "ram_mb": DEFAULT_RAM_MB,
                "cpus": DEFAULT_CPUS,
            },
            timeout=90,
        )
        assert created is not None
        vm_id = created["id"]
        assert isinstance(vm_id, str)
        assert created.get("name") == session_id
        assert wait_exec_ready(client, vm_id, timeout=EXEC_READY_TIMEOUT)
        assert client.post("/mcp/servers/local/refresh", timeout=30) == {
            "success": True,
            "server_id": "local",
            "instances": 1,
        }

        with delegated_vm_access(service, client, vm_id) as access, packed_npm_mcp(
            gateway_url=access.gateway_url, access_id=access.access_id, capability=access.capability,
        ) as mcp:
            listed = mcp.request("tools/list")
            tool_names = {tool["name"] for tool in listed["result"]["tools"]}
            assert {
                "capsem_status",
                "capsem_mcp_servers",
                "capsem_mcp_tool_list",
                "capsem_exec",
            } <= tool_names
            assert {
                "capsem_version",
                "capsem_suspend",
                "capsem_service_logs",
                "capsem_mcp_call",
                "capsem_mcp_default",
                "capsem_mcp_info",
                "capsem_mcp_tools",
            }.isdisjoint(tool_names)
            assert all(
                tool["description"] and tool["inputSchema"]["type"] == "object"
                for tool in listed["result"]["tools"]
            )

            route_servers = client.get(
                "/mcp/servers/list",
                timeout=30,
            )
            assert isinstance(route_servers, list)
            assert route_servers
            assert all(
                set(server) == EXPECTED_MCP_SERVER_FIELDS for server in route_servers
            )
            local_route_server = next(
                server for server in route_servers if server["name"] == "local"
            )
            assert local_route_server["enabled"] is True
            assert local_route_server["is_stdio"] is True
            assert local_route_server["source"] == "builtin"
            assert local_route_server["tool_count"] >= 3

            route_tools = client.get(
                "/mcp/servers/local/tools/list",
                timeout=30,
            )
            assert isinstance(route_tools, list)
            assert route_tools
            assert all(set(tool) == EXPECTED_MCP_TOOL_FIELDS for tool in route_tools)
            route_http_tool = next(
                tool
                for tool in route_tools
                if tool["namespaced_name"] == "local__http_headers"
            )
            assert route_http_tool["original_name"] == "http_headers"
            assert route_http_tool["server_name"] == "local"
            assert route_http_tool["permission_action"] in {"allow", "ask"}
            assert route_http_tool["permission_source"] in {
                "corp",
                "settings",
                "default",
            }
            assert route_http_tool["pin_changed"] is False

            # Execute alone does not grant inventory reads, even in this VM.
            for name, arguments in [
                ("capsem_mcp_list", {}),
                ("capsem_mcp_servers", {"vm_id": vm_id}),
                ("capsem_mcp_tool_list", {"vm_id": vm_id, "server_id": "local"}),
            ]:
                response = mcp.request("tools/call", {"name": name, "arguments": arguments})
                assert response["result"]["isError"] is True
                assert response["result"]["structuredContent"] == {"error": {"kind": "http", "status": 403}}
            inventory = _host_vm_mcp(mcp, vm_id, "tools/list", {})
            assert "error" not in inventory, inventory
            guest_http_tool = next(tool for tool in inventory["result"]["tools"] if tool["name"] == "local__http_headers")
            assert isinstance(guest_http_tool["inputSchema"], dict)

            with _connect_session_db(service, client, vm_id) as conn:
                assert "mcp_calls" not in {
                    row["name"]
                    for row in conn.execute(
                        "SELECT name FROM sqlite_master WHERE type = 'table'"
                    ).fetchall()
                }
                before_tool_count = conn.execute(
                    "SELECT COUNT(*) FROM tool_calls WHERE origin = 'mcp'"
                ).fetchone()[0]

            call_envelope = _host_vm_mcp(mcp, vm_id, "tools/call", {
                "name": "local__http_headers", "arguments": {"url": url, "method": "GET"},
            })
            assert isinstance(call_envelope, dict)
            assert call_envelope["jsonrpc"] == "2.0"
            assert "error" not in call_envelope
            assert call_envelope["result"]["content"][0]["type"] == "text"
            call_text = call_envelope["result"]["content"][0]["text"]
            assert "Status: 200 OK" in call_text
            assert "content-type:" in call_text.lower()

        with _connect_session_db(service, client, vm_id) as conn:
            tool_rows = _eventually(
                lambda: _rows(
                    conn,
                    """
                    SELECT event_id, server_name, method, tool_name, decision,
                           bytes_sent, bytes_received, arguments AS request_preview,
                           response_preview, trace_id
                    FROM tool_calls
                    WHERE method = 'tools/call'
                      AND tool_name IN ('http_headers', 'local__http_headers')
                      AND origin = 'mcp'
                    ORDER BY id DESC
                    LIMIT 1
                    """,
                ),
                lambda rows: len(rows) == 1,
            )
            tool_row = tool_rows[0]
            assert (
                conn.execute(
                    "SELECT COUNT(*) FROM tool_calls WHERE origin = 'mcp'"
                ).fetchone()[0]
                == before_tool_count + 1
            )
            _assert_event_id(tool_row["event_id"])
            assert tool_row["server_name"] == "local"
            assert tool_row["method"] == "tools/call"
            assert tool_row["tool_name"] in {"http_headers", "local__http_headers"}
            assert tool_row["decision"] == "allowed"
            assert tool_row["bytes_sent"] > 0
            assert tool_row["bytes_received"] > 0
            assert "local__http_headers" in tool_row["request_preview"]
            assert "Status: 200 OK" in tool_row["response_preview"]
            assert tool_row["trace_id"]

            net_rows = _rows(
                conn,
                """
                SELECT event_id, domain, method, path, status_code, decision,
                       conn_type, bytes_received
                FROM net_events
                WHERE conn_type = 'mcp_builtin'
                  AND path = '/html/about'
                ORDER BY id DESC
                LIMIT 1
                """,
            )
            assert len(net_rows) == 1
            net_row = net_rows[0]
            _assert_event_id(net_row["event_id"])
            assert net_row["domain"] == "127.0.0.1"
            assert net_row["method"] == "GET"
            assert net_row["status_code"] == 200
            assert net_row["decision"] == "allowed"
            assert net_row["bytes_received"] > 0

            security_rows = _rows(
                conn,
                """
                SELECT event_id, event_type, rule_id, rule_action, detection_level,
                       rule_json, trace_id
                FROM security_rule_events
                WHERE event_id = ?
                ORDER BY id
                """,
                (tool_row["event_id"],),
            )
            assert security_rows
            assert any(row["event_type"] == "mcp.tool_call" for row in security_rows)
            assert any(
                row["rule_id"] == "profiles.rules.default_mcp" for row in security_rows
            )
            assert {row["rule_action"] for row in security_rows} <= {"allow", "ask"}
            assert all(
                row["detection_level"] in {"none", "informational"}
                for row in security_rows
            )
            assert all(row["trace_id"] == tool_row["trace_id"] for row in security_rows)
            for row in security_rows:
                event = security_payload(conn, row["event_id"])
                rule = json.loads(row["rule_json"])
                assert event["event_type"] == "mcp.tool_call"
                assert event["mcp"]["server_name"] == "local"
                assert event["mcp"]["tool_call_name"] in {
                    "http_headers",
                    "local__http_headers",
                }
                assert rule["name"]
    finally:
        if old_corp_config is None:
            os.environ.pop("CAPSEM_CORP_CONFIG", None)
        else:
            os.environ["CAPSEM_CORP_CONFIG"] = old_corp_config
        if mock_proc is not None:
            stop_process(mock_proc)
        with suppress(Exception):
            service.client().delete(f"/vms/{vm_id or session_id}/delete", timeout=30)
        service.stop()
