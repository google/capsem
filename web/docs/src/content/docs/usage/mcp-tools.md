---
title: MCP Tools
description: Configure the SDK-backed Capsem MCP server and use its typed tools.
sidebar:
  order: 2
---

`@capsem/mcp` is a standalone Node.js stdio server for AI clients. It uses
`@capsem/sdk` for every operation and communicates only with the authenticated
Capsem HTTP gateway. It does not open the service UDS, inspect VM state, or
start Capsem services.

## Install and configure

Install the npm package separately from the native Capsem package:

```sh
npm install --global @capsem/mcp
```

The native installer does not install Node.js or download npm packages. Pass an
explicit gateway URL, operator-issued access ID, and transport timeout when
registering the server. The operator creates scoped access through
`POST /agent-access`; supply the managed capability from issuance only through
`CAPSEM_AGENT_CAPABILITY`. Token files, operator environment fallback, and
credential arguments are unsupported. For example:

```json
{
  "mcpServers": {
    "capsem": {
      "command": "capsem-mcp",
      "args": ["--gateway-url", "http://127.0.0.1:19222", "--access-id", "<operator-issued-access-id>", "--timeout-ms", "30000"],
      "env": {"CAPSEM_AGENT_CAPABILITY": "${CAPSEM_AGENT_CAPABILITY}"}
    }
  }
}
```

Use your MCP client's secret or environment-variable support rather than
committing the capability. It belongs to the host MCP process. Do not copy it
into a VM, container, tool argument, or webpage. Revocation, expiry, or service
restart requires fresh operator-issued access; the server never falls back to
operator authority.

stdout carries MCP protocol messages only. Sanitized diagnostics use stderr.
Successful tools return structured content. Failures set `isError` and return a
machine-readable category and, for HTTP failures, a status code. Gateway bodies,
tokens, registry credentials, and low-level causes are omitted from MCP errors.

`--timeout-ms` is the HTTP transport deadline. `timeout_secs` on `capsem_exec`
and `capsem_run` is the guest command deadline. Set the HTTP timeout high enough
for the guest deadline. Cancelling a tool call cancels its local HTTP request;
it does not delete the VM and cannot undo a mutation the gateway already
accepted. Mutations are not retried automatically.

## Images

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_image_list` | `refresh?` | List service-admitted images, compatible immutable pins and reported cache state. Unknown cache state does not prove readiness. |
| `capsem_image_pull` | `image` | Prefetch an admitted image and return its resolved pin. |

Image pulls preserve service-owned admission and registry credentials. They
create no VM and are not retried automatically.

## VM lifecycle and files

The image catalog and prefetch tools work without creating a VM:

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_image_list` | `refresh?` | Read the admitted catalog, immutable image pins, and reported disk-cache state. Unknown state does not establish readiness. |
| `capsem_image_pull` | `image` | Prefetch an admitted image and return its resolved pin. Registry credentials stay service-owned. |

All VM-scoped tools take the immutable `vm_id` returned by `capsem_create` or
`capsem_list`.

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_status` | — | Read gateway and service status. |
| `capsem_list` | — | List VMs and their typed lifecycle state. |
| `capsem_create` | `name?`, `cpus?`, `memory?`, `env?`, `network_ids?`, `image?`, `command?`, `registry?` | Create a detached VM from the installed runtime image (default 4 CPUs, 12 GiB). Memory is GiB; an image selects OCI execution. |
| `capsem_info` | `vm_id` | Read VM identity, resources, network, files, and telemetry. |
| `capsem_list_credentials` | `session_id` | List credential binding metadata authorized by the live sandbox policy. |
| `capsem_request_credential` | `session_id`, one of `binding_id` or `binding` | Request an existing credential or ask for one by exact HTTPS origin and placement. Repeating the request returns the same review or the approved opaque reference. |
| `capsem_exec` | `vm_id`, `command`, `timeout_secs?` | Execute in an existing VM. |
| `capsem_run` | `command`, `cpus?`, `memory?`, `env?`, `timeout_secs?` | Execute once in a temporary VM. |
| `capsem_start` / `capsem_stop` | `vm_id` | Start or stop a VM. |
| `capsem_pause` / `capsem_resume` | `vm_id` | Warm pause is disabled in 0.7.1 (#378). Resume starts a stopped persistent VM. |
| `capsem_delete` | `vm_id` | Delete the VM and its owned state. |
| `capsem_fork` | `vm_id`, `name`, `description?` | Create a stopped fork. |
| `capsem_persist` | `vm_id`, `name` | Retain an ephemeral VM under a stable name. |
| `capsem_purge` | `all?` | Purge service-reported disposable state. |
| `capsem_list_files` | `vm_id`, `path?`, `depth?` | List workspace files. |
| `capsem_read_file` | `vm_id`, `path`, `encoding?`, `offset?`, `max_bytes?` | Read a bounded window of file content as UTF-8 or base64. |
| `capsem_write_file` | `vm_id`, `path`, `content`, `encoding?` | Write UTF-8 or base64 bytes. |
| `capsem_container_status` | `vm_id` | Read workload diagnostics; creation already waits for readiness. |
| `capsem_port_open` | `vm_id`, `guest_port`, `host_port?`, `authenticate?` | Open a workload port; target selection is automatic. |
| `capsem_port_list` / `capsem_port_close` | `vm_id`, `port_id?` | Inspect or close the workload's ports. |

File transfers use the gateway's existing file API and require a running VM's
security ledger. Cancelling a request never deletes a VM.

## Diagnostics and audit

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_vm_logs` | `vm_id`, `grep?`, `tail?`, `max_bytes?` | Read VM serial and process logs. |
| `capsem_host_logs` | `source?`, `grep?`, `tail?`, `max_bytes?` | Read an allowlisted host log. |
| `capsem_panics` | `since?`, `limit?` | Read structured host panics. |
| `capsem_triage` | `vm_id?`, `since?`, `limit?` | Correlate host and optional VM failures. |
| `capsem_timeline` | `vm_id`, `trace_id?`, `since?`, `limit?`, `layers?` | Read correlated session events. |
| `capsem_history` | `vm_id`, `search?`, `limit?`, `offset?` | Read command and audit history. |
| `capsem_stats` / `capsem_stats_detail` | `vm_id` | Read aggregate or typed detailed telemetry. |

These tools query the same logger-owned data used by the SDK and UI. They do not
open SQLite directly or maintain a second projection cache.

## Private networks

`capsem_network_create`, `capsem_network_list`, `capsem_network_inspect`, and
`capsem_network_delete` manage networks by immutable `network_id`.
`capsem_network_attach` and `capsem_network_detach` change membership with an
immutable `vm_id`. `capsem_network_logs` reads cursor-based audit events and
accepts VM, connection, event type, decision, and time filters.

## Saved environments

Lists and reads use delegated inspect access. A proposal returns its request
receipt for operator review. Reuse the same `request_id` when retrying an
identical proposal.

| Tool | Inputs | Result |
| --- | --- | --- |
| `capsem_environment_list` | `search?`, `limit?`, `after?` | List visible environments with a cursor for the next page. |
| `capsem_environment_get` | `environment_id` | Read the current saved environment and its revision. |
| `capsem_environment_create` | `request_id`, `specification`, `reason`, `requesting_sandbox` | Propose an environment fork for the specified running sandbox. Supply its `session_id` and owner `generation`. |
| `capsem_environment_update` | `environment_id`, `base_revision_id`, `request_id`, `specification`, `reason` | Propose changes against the exact saved revision used by the requesting sandbox. |

## Published skill and rule catalogs

Catalog reads require delegated discovery access. Pass the `catalog` snapshot
returned by list or search when fetching an exact version.

| Tool | Inputs | Result |
| --- | --- | --- |
| `capsem_skill_list` | `limit?`, `after?` | List skill versions and the current catalog snapshot. |
| `capsem_skill_search` | `search`, `limit?`, `after?` | Search skill metadata and return the catalog snapshot. |
| `capsem_skill_get` | `skill_id`, `version`, `catalog` | Read the complete verified skill files and metadata. |
| `capsem_rule_list` | `limit?`, `after?` | List rule versions and the current catalog snapshot. |
| `capsem_rule_search` | `search`, `limit?`, `after?` | Search rule metadata and return the catalog snapshot. |
| `capsem_rule_get` | `rule_id`, `version`, `catalog` | Read the verified rule definition, parameters, and metadata. |

## Sandbox MCP servers

Each sandbox uses the MCP servers and permissions applied from its saved
environment and corporate policy. The host MCP client needs `inspect` access
on the running sandbox's owner generation for inventory and search, and
`execute` access for refresh and tool calls.

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_mcp_servers` | `vm_id` | List the sandbox's MCP servers and their current status. |
| `capsem_mcp_tool_list` | `vm_id`, `server_id` | List the server's live tool definitions. |
| `capsem_mcp_tool_search` | `vm_id`, `server_id`, `search` | Find live tools by name or description. |
| `capsem_mcp_refresh` | `vm_id`, `server_id` | Refresh discovery for a configured server in the selected sandbox. |
| `capsem_mcp_tool_call` | `vm_id`, `server_id`, `tool_id`, `arguments` | Call a tool by its original name through the selected sandbox's MCP policy. |

Agents running inside the guest use the VM-owned MCP relay. The relay binds
tool calls to that VM for policy and ledger attribution.

### Published MCP templates

The `discover` operation grants access to the configured MCP catalog. Pass the
`catalog` object returned by list or search when reading a template version.

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_mcp_list` | `limit?`, `after?` | List template versions from the current catalog snapshot. |
| `capsem_mcp_search` | `search`, `limit?`, `after?` | Find template versions by catalog metadata. |
| `capsem_mcp_get` | `mcp_id`, `version`, `catalog` | Read a template's configuration requirements and published tool metadata. |

A guest agent also discovers `capsem__expose_port` from its VM-owned endpoint.
It must select the `container` or `vm` namespace explicitly and may request host
port zero for allocation. Trusted VM identity comes from the existing relay;
the schema accepts no VM ID, gateway token, or control socket. MCP admission and
tool-call logging wrap the request, then the VM owner's existing exposure policy
and network audit run before any listener can forward traffic.

`capsem_pause` and `capsem_status` are the canonical tool names. The npm server
does not expose the retired `capsem_suspend`, `capsem_version`, or duplicate
`capsem_service_logs` tools.
