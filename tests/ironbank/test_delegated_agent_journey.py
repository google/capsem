"""A coding agent's journey: CLI grant, packed MCP server, gateway, service, VM.

Everything an agent touches is real. The only credential it receives is the one
`capsem access grant` prints.
"""

from __future__ import annotations

import json
import tomllib
import uuid
from contextlib import closing, contextmanager

import pytest
from helpers.gateway import TcpHttpClient
from helpers.npm_mcp import McpSession, packed_npm_mcp, structured
from helpers.service import ServiceInstance, exec_output_text, vm_name
from helpers.service_gateway import ServiceGateway
from helpers.session_ledger import open_session_ledger

from tests.ironbank.test_cli_gateway import command, success

pytestmark = pytest.mark.integration

SCOPE_REFUSED = {"kind": "http", "status": 403, "code": "scope_denied"}


def operator(service, method, path, body=None):
    status, value = service.client().call_json(method, path, body, timeout=90)
    assert status == 200, (method, path, status, value)
    return value


def save(service, name, **extra):
    saved = operator(service, "POST", "/environments/create", {
        "request_id": str(uuid.uuid4()), "reason": "delegated journey",
        "specification": {"name": name, "variables": {"JOURNEY": name}, **extra},
    })
    assert saved["application"] == "applied", saved
    return saved["result"]


def grant(service, *arguments):
    """What an operator pastes, parsed from exactly what the CLI printed."""
    printed = success(command(service, "access", "grant", *arguments)).decode()
    claude, _ = json.JSONDecoder().raw_decode(printed[printed.index("\n{") + 1:])
    codex = tomllib.loads(printed[printed.index("[mcp_servers"):])
    server = claude["mcpServers"]["capsem"]
    assert codex["mcp_servers"]["capsem"] == server
    assert server["command"] == "capsem-mcp"
    options = dict(zip(server["args"][::2], server["args"][1::2], strict=True))
    capability = server["env"].pop("CAPSEM_AGENT_CAPABILITY")
    assert server["env"] == {} and capability not in str(server["args"])
    return {
        "gateway_url": options["--gateway-url"], "access_id": options["--access-id"], "capability": capability,
    }


@contextmanager
def running_service():
    service = ServiceInstance(isolated_corp_config=True)
    try:
        service.start()
        gateway = ServiceGateway(service)
        gateway.start()
        yield service, gateway
    finally:
        service.stop()


def call(mcp: McpSession, name, arguments=None) -> dict:
    value = structured(mcp.call_tool(name, arguments))
    assert isinstance(value, dict), (name, value)
    return value


def refused(mcp: McpSession, name, arguments):
    result = mcp.request("tools/call", {"name": name, "arguments": arguments})["result"]
    assert result.get("isError") is True, (name, result)
    return result["structuredContent"]["error"]


def test_an_agent_works_in_its_environment_and_nowhere_else():
    with running_service() as (service, gateway):
        allowed, other = save(service, "agent-allowed"), save(service, "agent-other")
        operators_vm = operator(service, "POST", "/vms/create", {
            "name": vm_name("operator-only"), "environment": other,
        })["id"]
        access = grant(service, "agent-allowed", "--expires-in", "20m")
        listed = json.loads(success(command(service, "access", "list")))["access"]
        assert [entry["id"] for entry in listed] == [access["access_id"]]
        assert access["capability"] not in json.dumps(listed)

        agent = TcpHttpClient(access["gateway_url"], f"{access['access_id']}.{access['capability']}")
        with closing(agent), packed_npm_mcp(**access) as mcp:
            scope = call(mcp, "capsem_access_get")["scope"]
            assert scope["environment_ids"] == [allowed["environment_id"]]
            environments = call(mcp, "capsem_environment_list")["environments"]
            assert [item["environment"] for item in environments] == [allowed]

            launch = {"environment_id": other["environment_id"]}
            assert refused(mcp, "capsem_vm_create", launch) == SCOPE_REFUSED
            for body in (
                {"environment": other}, {}, {"environment": allowed, "env": {"HTTP_PROXY": "http://elsewhere.example"}},
                {"environment": allowed, "from": operators_vm}, {"container": {"image": "docker://busybox"}},
            ):
                status, refusal = agent.call_json("POST", "/vms/create", body)
                assert (status, refusal["code"]) == (403, "scope_denied"), (body, refusal)

            vm = call(mcp, "capsem_vm_create", {
                "environment_id": allowed["environment_id"], "name": vm_name("agent"),
            })["vm_id"]
            output = call(mcp, "capsem_vm_exec", {
                "vm_id": vm, "command": 'printf "%s" "$JOURNEY"', "timeout_secs": 30,
            })
            assert output["exit_code"] == 0 and exec_output_text(output) == "agent-allowed", output
            mcp.call_tool("capsem_file_write", {"vm_id": vm, "path": "/root/note.txt", "content": "from the agent\n"})
            assert call(mcp, "capsem_file_read", {"vm_id": vm, "path": "/root/note.txt"})["content"] == (
                "from the agent\n"
            )
            read = call(mcp, "capsem_vm_exec", {
                "vm_id": vm, "command": "cat /root/note.txt", "timeout_secs": 30,
            })
            assert exec_output_text(read) == "from the agent\n"
            assert [item["id"] for item in call(mcp, "capsem_vm_list")["sandboxes"]] == [vm]
            for tool in ("capsem_vm_info", "capsem_vm_logs", "capsem_vm_stop", "capsem_vm_delete", "capsem_file_list"):
                assert refused(mcp, tool, {"vm_id": operators_vm}) == SCOPE_REFUSED, tool
            foreign = {"vm_id": operators_vm, "command": "id", "timeout_secs": 5}
            assert refused(mcp, "capsem_vm_exec", foreign) == SCOPE_REFUSED

            # Ownership follows the VM, not one boot of it.
            before = call(mcp, "capsem_vm_info", {"vm_id": vm})["environment"]["owner_generation"]
            mcp.call_tool("capsem_vm_stop", {"vm_id": vm})
            mcp.call_tool("capsem_vm_start", {"vm_id": vm})
            after = call(mcp, "capsem_vm_info", {"vm_id": vm})["environment"]["owner_generation"]
            assert after != before
            assert exec_output_text(call(mcp, "capsem_vm_exec", {
                "vm_id": vm, "command": "cat /root/note.txt", "timeout_secs": 30,
            })) == "from the agent\n"

            proposal = str(uuid.uuid4())
            receipt = call(mcp, "capsem_environment_update", {
                "request_id": proposal, "environment_id": allowed["environment_id"],
                "base_revision_id": allowed["revision_id"], "reason": "needs a pager",
                "specification": {"name": "agent-allowed", "variables": {"JOURNEY": "agent-allowed", "PAGER": "less"}},
            })
            assert receipt["decision"] == "pending", receipt
            assert call(mcp, "capsem_request_get", {"request_id": proposal}) == receipt
            status, _ = agent.call_json("POST", f"/requests/{proposal}/resolve", {
                "observed_revision": receipt["observed_revision"], "decision": "approve", "reason": "self approval",
            })
            assert status == 403
            withdrawn = call(mcp, "capsem_request_cancel", {
                "request_id": proposal, "observed_revision": receipt["observed_revision"], "reason": "not needed",
            })
            assert withdrawn["decision"] == "cancelled", withdrawn
            unchanged = operator(service, "GET", f"/environments/{allowed['environment_id']}/info")
            assert unchanged["document"]["identity"]["revision_id"] == allowed["revision_id"]

            for method, path, body in (
                ("POST", "/credentials/inject", {"provider": "openai", "value": "must-not-store", "storage": "memory"}),
                ("PATCH", "/settings/edit", {}), ("GET", "/settings/info", None),
                ("PUT", "/corp/edit", {}), ("GET", "/corp/info", None),
                ("POST", "/agent-access", {}), ("DELETE", f"/agent-access/{access['access_id']}", None),
                ("GET", "/requests/list", None), ("GET", f"/requests/{proposal}/info", None),
                ("POST", f"/environments/{allowed['environment_id']}/apply", {}),
                ("POST", f"/environments/{allowed['environment_id']}/promote", {}),
                ("POST", f"/vms/{vm}/fork", {"name": "copy"}), ("POST", "/purge", {"all": True}),
                ("GET", f"/requests/{uuid.uuid4()}/status", None),
            ):
                status, refusal = agent.call_json(method, path, body)
                assert (status, refusal["code"]) == (403, "scope_denied"), (method, path, refusal)

            mcp.call_tool("capsem_vm_delete", {"vm_id": vm})
            assert call(mcp, "capsem_vm_list")["sandboxes"] == []
            temporary = call(mcp, "capsem_vm_create", {"environment_id": allowed["environment_id"]})["vm_id"]
            mcp.call_tool("capsem_vm_stop", {"vm_id": temporary})
            assert call(mcp, "capsem_vm_list")["sandboxes"] == [], "a temporary VM ends when it stops"
            left = call(mcp, "capsem_vm_create", {"environment_id": allowed["environment_id"]})["vm_id"]

            success(command(service, "access", "revoke", access["access_id"]))
            for name, arguments in (
                ("capsem_vm_list", {}), ("capsem_vm_create", {"environment_id": allowed["environment_id"]}),
                ("capsem_vm_exec", {"vm_id": left, "command": "id"}), ("capsem_vm_delete", {"vm_id": left}),
            ):
                assert refused(mcp, name, arguments) == {"kind": "http", "status": 401}, name

        # The operator keeps the VM, and new access does not inherit it.
        assert {item["id"] for item in operator(service, "GET", "/vms/list")["sandboxes"]} == {operators_vm, left}
        later = grant(service, "agent-allowed")
        successor = TcpHttpClient(later["gateway_url"], f"{later['access_id']}.{later['capability']}")
        with closing(successor):
            assert successor.call_json("GET", "/vms/list") == (200, {"sandboxes": []})
            assert successor.call_json("GET", f"/vms/{left}/info")[0] == 403
        operator(service, "DELETE", f"/vms/{left}/delete")
        operator(service, "DELETE", f"/vms/{operators_vm}/delete")

        service_log = service.stop_and_read_log()
        logs = service_log + gateway.stop_and_read_log()
        assert access["capability"] not in logs and later["capability"] not in logs
        with closing(open_session_ledger(service.home_dir / "sessions" / "host.db")) as ledger:
            created = dict(ledger.execute(
                "SELECT session_id, actor FROM host_events WHERE kind = 'session_created'"
            ).fetchall())
        assert created == {operators_vm: "service", **dict.fromkeys((vm, temporary, left), f"agent:{access['access_id']}")}


def test_every_offered_tool_works_with_the_grant_that_offers_it():
    """A tool that a full grant can only have refused must not be registered."""
    with running_service() as (service, _):
        environment = save(service, "tool-contract", mcps={"permissions": {
            "local": {"default": "block", "tools": {"echo": "allow"}},
        }})
        access = grant(service, "tool-contract")
        with packed_npm_mcp(**access) as mcp:
            offered = {tool["name"] for tool in mcp.request("tools/list")["result"]["tools"]}
            launch = {"environment_id": environment["environment_id"]}
            vm = {"vm_id": call(mcp, "capsem_vm_create", {**launch, "name": vm_name("tools")})["vm_id"]}
            temporary = {"vm_id": call(mcp, "capsem_vm_create", launch)["vm_id"]}
            proposal = {"request_id": str(uuid.uuid4()), "reason": "contract"}
            specification = {"name": "tool-contract", "variables": {"PAGER": "less"}}
            local = {**vm, "server_id": "local"}
            page: dict = {"limit": 1}
            catalog = {"version": "1.0.0", "catalog": {"reference": "none", "digest": "none", "snapshot": "none"}}
            calls: list[tuple[str, dict]] = [
                ("capsem_access_get", {}), ("capsem_vm_list", {}), ("capsem_vm_info", vm),
                ("capsem_vm_exec", {**vm, "command": "true", "timeout_secs": 30}),
                ("capsem_file_write", {**vm, "path": "/root/a", "content": "a"}),
                ("capsem_file_read", {**vm, "path": "/root/a"}), ("capsem_file_list", vm),
                ("capsem_container_status", vm), ("capsem_vm_logs", {**vm, "tail": 1}), ("capsem_vm_timeline", vm),
                ("capsem_vm_history", vm), ("capsem_vm_stats", vm), ("capsem_vm_stats_detail", vm),
                ("capsem_mcp_server_list", vm), ("capsem_mcp_server_refresh", local), ("capsem_mcp_tool_list", local),
                ("capsem_mcp_tool_search", {**local, "search": "echo"}),
                ("capsem_mcp_tool_call", {**local, "tool_id": "echo", "arguments": {"text": "hi"}}),
                ("capsem_environment_list", {}), ("capsem_environment_get", launch),
                ("capsem_credential_list", vm), ("capsem_credential_request", {**vm, "binding_id": str(uuid.uuid4())}),
                ("capsem_environment_create", {
                    **vm, "request_id": str(uuid.uuid4()), "reason": "contract",
                    "specification": {**specification, "name": "tool-contract-copy"},
                }),
                *((f"capsem_{kind}_{verb}", {**page, **({"search": "a"} if verb == "search" else {})})
                  for kind in ("skill", "rule", "mcp") for verb in ("list", "search")),
                *((f"capsem_{kind}_get", {f"{kind}_id": "none", **catalog}) for kind in ("skill", "rule", "mcp")),
                ("capsem_vm_persist", {**temporary, "name": vm_name("kept")}), ("capsem_vm_delete", temporary),
                # One VM now runs the environment, so an update has one requester.
                ("capsem_environment_update", {
                    **proposal, **launch, "base_revision_id": environment["revision_id"], "specification": specification,
                }),
                ("capsem_request_get", {"request_id": proposal["request_id"]}),
                ("capsem_request_cancel", {
                    "request_id": proposal["request_id"], "observed_revision": "FROM_RECEIPT", "reason": "contract",
                }),
                ("capsem_vm_stop", vm), ("capsem_vm_start", vm),
                ("capsem_vm_run", {**launch, "command": "true", "timeout_secs": 30}),
            ]
            called = {name for name, _ in calls} | {"capsem_vm_create"}
            assert offered == called, "every registered tool needs a real call here"
            # These name something that does not exist, or a container this VM lacks.
            may_fail = {
                "capsem_skill_get", "capsem_rule_get", "capsem_mcp_get", "capsem_credential_request",
                "capsem_container_status",
                *(f"capsem_{kind}_{verb}" for kind in ("skill", "rule", "mcp") for verb in ("list", "search")),
            }
            failures = {}
            observed = ""
            for name, arguments in calls:
                if arguments.get("observed_revision"):
                    arguments = {**arguments, "observed_revision": observed}
                response = mcp.request("tools/call", {"name": name, "arguments": arguments})
                result = response.get("result", response)
                if name == "capsem_request_get":
                    observed = result.get("structuredContent", {}).get("observed_revision", "")
                error = (result.get("structuredContent") or {}).get("error") or {}
                if "error" in response or error.get("status") in (401, 403) or (
                    result.get("isError") and name not in may_fail
                ):
                    failures[name] = result
            assert failures == {}
