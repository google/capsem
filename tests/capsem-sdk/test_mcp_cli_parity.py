"""CLI <-> MCP parity.

Fails when a CLI subcommand exists without a corresponding MCP tool (or vice
versa) unless explicitly excluded with a reason. This is the guardrail that
would have caught us shipping capsem_image_* MCP tools after the CLI
dropped the image concept.

Refinement policy: when either surface legitimately diverges, update the
mapping below with a one-liner reason. No silent drift.
"""

import re
from pathlib import Path

import pytest
from capsem_builder.gate.tools.audit import cli_surface

REPO_ROOT = Path(__file__).resolve().parents[2]
MCP_SRC = REPO_ROOT / "mcp" / "typescript" / "src"


# ---------------------------------------------------------------------------
# Mapping: MCP tool -> CLI path (space-separated), or (None, reason)
# ---------------------------------------------------------------------------

MCP_TO_CLI: dict[str, str | tuple[None, str]] = {
    # VMs launched under the caller's own grant
    "capsem_access_get": (None, "reads the caller's own scope; `access list` is the operator view"),
    "capsem_vm_list": "list",
    "capsem_vm_create": "create",
    "capsem_vm_info": "info",
    "capsem_vm_exec": "exec",
    "capsem_vm_run": "run",
    "capsem_vm_delete": "delete",
    "capsem_vm_persist": "persist",
    "capsem_vm_logs": "logs",
    "capsem_vm_history": "history",
    "capsem_vm_start": (None, "VM lifecycle action; CLI start controls the host service"),
    "capsem_vm_stop": (None, "stops one VM; CLI stop controls the host service"),
    "capsem_vm_timeline": (None, "correlated activity for agents; no CLI view"),
    "capsem_vm_stats": (None, "structured VM telemetry for agents"),
    "capsem_vm_stats_detail": (None, "typed VM activity records for agents"),
    "capsem_container_status": (None, "typed container readiness for agent workflows"),
    "capsem_file_list": (None, "structured inventory; CLI uses `capsem cp` or shell"),
    "capsem_file_read": (None, "agent file access; CLI uses `capsem cp` or shell"),
    "capsem_file_write": (None, "agent file access; CLI uses `capsem cp` or shell"),
    # Saved environments and requests for operator review
    "capsem_environment_list": (None, "lists environments in the caller's scope"),
    "capsem_environment_get": (None, "reads one environment in the caller's scope"),
    "capsem_environment_create": (None, "proposes a new environment for review"),
    "capsem_environment_update": (None, "proposes an environment change for review"),
    "capsem_credential_list": (None, "lists approved credential bindings for one VM"),
    "capsem_credential_request": (None, "asks for credential access for one VM"),
    "capsem_request_get": (None, "reads the outcome of the caller's own proposal"),
    "capsem_request_cancel": (None, "withdraws the caller's own proposal"),
    # Published catalogs
    "capsem_rule_get": (None, "reads an exact published rule"),
    "capsem_rule_list": (None, "lists published rules"),
    "capsem_rule_search": (None, "searches published rules"),
    "capsem_skill_get": (None, "reads an exact published skill"),
    "capsem_skill_list": (None, "lists published skills"),
    "capsem_skill_search": (None, "searches published skills"),
    "capsem_mcp_list": (None, "lists published MCP templates"),
    "capsem_mcp_search": (None, "searches published MCP templates"),
    "capsem_mcp_get": (None, "reads an exact published MCP template"),
    # MCP servers inside one VM
    "capsem_mcp_server_list": (None, "live server inventory for one VM"),
    "capsem_mcp_server_refresh": (None, "refreshes discovery for one VM's server"),
    "capsem_mcp_tool_list": (None, "live tool definitions for one VM's server"),
    "capsem_mcp_tool_search": (None, "live tool search for one VM's server"),
    "capsem_mcp_tool_call": (None, "calls a tool through one VM's server"),
}

# CLI subcommands that legitimately have no MCP tool.
CLI_ONLY: dict[str, str] = {
    # Host MCP runs on delegated access, which never reaches these.
    "access grant": "operator issue of delegated access",
    "access list": "operator inventory of delegated access",
    "access revoke": "operator revocation of delegated access",
    "fork": "copies a session outside the scope that launched it",
    "purge": "removes sessions of every owner",
    "images": "host-wide image catalog",
    "images pull": "host-wide image admission",
    "status": "host-wide service status",
    "network create": "host-wide network administration",
    "network list": "host-wide network administration",
    "network inspect": "host-wide network administration",
    "network delete": "host-wide network administration",
    "network connect": "host-wide network administration",
    "network disconnect": "host-wide network administration",
    "network logs": "host-wide network audit",
    "suspend": "saves a running VM on Linux x86_64 only (#378); no MCP tool yet",
    "resume": "starting a stopped VM is capsem_vm_start",
    "shell": "interactive terminal -- not an MCP concept",
    "restart": "reboot a persistent session; no MCP tool yet (drift candidate)",
    # Service-level / install-time -- not session-scoped, not AI-callable
    "update": "self-updater",
    "doctor": "boots a VM and runs capsem-doctor; could be MCP later",
    "completions": "shell completions generator",
    "uninstall": "system uninstaller",
    "install": "registers the LaunchAgent / systemd unit",
    "start": "start the background service daemon",
    "stop": "stop the background service daemon",
    "support-bundle": "host-side bug-report bundler; no service round-trip, not an AI concept",
    "cp": "host/session file copy convenience; MCP uses capsem_file_read and capsem_file_write",
    "proxy": "long-lived local HTTP proxy process; MCP tools use the service gateway",
    "version": "human CLI build metadata; agents do not read host status",
    "assets status": "runtime asset diagnostics; agents do not read host status",
    "assets ensure": "local runtime asset repair; host MCP owns no asset download authority",
    "requests info": "operator access to the full frozen approval review",
    "requests list": "operator environment approval inbox",
    "requests resolve": "operator decision or authenticated requester withdrawal",
}


# ---------------------------------------------------------------------------
# Source parsers
# ---------------------------------------------------------------------------

_MCP_TOOL_RE = re.compile(r"registerTool\(\s*'(?P<name>capsem_[a-z_]+)'")


def parse_mcp_tools() -> set[str]:
    """Extract tool names from the npm MCP's TypeScript registrations."""
    return {
        match.group("name")
        for path in MCP_SRC.glob("*.ts")
        for match in _MCP_TOOL_RE.finditer(path.read_text())
    }


def parse_cli_subcommands() -> set[str]:
    """Use the fail-closed public-surface owner, including external Args enums."""
    return set(cli_surface.capsem_cli_surface())


# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------


def test_cli_inventory_includes_external_and_nested_command_owners():
    assert {"images", "images pull", "network list", "assets status"} <= parse_cli_subcommands(), (
        "CLI parity must see typed-argument namespaces and nested owners, not only flattened enums."
    )


def test_every_mcp_tool_is_declared():
    """Every npm MCP tool must be listed in MCP_TO_CLI."""
    actual = parse_mcp_tools()
    declared = set(MCP_TO_CLI)
    missing = actual - declared
    stale = declared - actual
    assert not missing, (
        f"MCP tools not declared in MCP_TO_CLI: {sorted(missing)}. "
        "Add them with their CLI path or (None, reason)."
    )
    assert not stale, (
        f"MCP_TO_CLI references tools that no longer exist: {sorted(stale)}. "
        "Remove these entries."
    )


def test_every_cli_subcommand_is_declared():
    """Every CLI subcommand must map from some MCP tool OR be in CLI_ONLY."""
    actual = parse_cli_subcommands()

    declared_targets = {v for v in MCP_TO_CLI.values() if isinstance(v, str)} | set(
        CLI_ONLY
    )

    missing = actual - declared_targets
    stale = declared_targets - actual
    assert not missing, (
        f"CLI subcommands with no MCP tool and not in CLI_ONLY: {sorted(missing)}. "
        "Either add an MCP tool or add to CLI_ONLY with a reason."
    )
    assert not stale, (
        f"Mapping references CLI subcommands that do not exist: {sorted(stale)}. "
        "Update MCP_TO_CLI or CLI_ONLY."
    )


@pytest.mark.parametrize(
    "tool,target",
    [(t, v) for t, v in MCP_TO_CLI.items() if isinstance(v, str)],
)
def test_mcp_tool_cli_target_exists(tool: str, target: str):
    """The CLI path declared for each MCP tool must actually exist in clap."""
    cli = parse_cli_subcommands()
    assert target in cli, (
        f"{tool} is declared to map to `capsem {target}`, but that subcommand "
        f"does not exist in capsem CLI."
    )
