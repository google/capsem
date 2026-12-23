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

Install the npm package separately from the native Capsem package. It needs
Node.js 20 or later:

```sh
npm install --global @capsem/mcp
```

Then issue access to one or more saved environments, by name or ID:

```sh
capsem access grant my-environment --expires-in 8h
```

This prints the configuration to paste, for Claude Code and for Codex. For
Claude Code it looks like this:

```json
{
  "mcpServers": {
    "capsem": {
      "command": "capsem-mcp",
      "args": ["--gateway-url", "http://127.0.0.1:19222", "--access-id", "<access-id>"],
      "env": {"CAPSEM_AGENT_CAPABILITY": "<capability>"}
    }
  }
}
```

The capability is a secret and is shown only once. Keep it in the client's
private configuration. Do not commit it, or copy it into a VM, a tool argument
or a web page. If you lose it, revoke the access and issue a new one.

## What an agent may do

By default an agent can do everything in this table within the environments you
named. Pass `--allow` with a comma-separated list to give it less.

| Operation | What it permits |
| --- | --- |
| `discover` | Browse published skills, rules and MCP templates. |
| `inspect` | Read the named environments, and the tools and credential bindings of VMs in scope. |
| `propose` | Propose changes to environments and request credentials. You approve or deny them. |
| `cancel-own` | Withdraw its own proposals. |
| `execute` | Run commands and MCP tools in VMs in scope. |
| `launch` | Launch VMs from the current revision of the named environments. |
| `manage-owned-sessions` | List, start, stop, delete, read records of, and transfer files with VMs it launched. |

An agent launches an environment as you saved it. It cannot choose another
image, or add variables, mounts, networks, scripts, credentials or resources.
It never approves requests, injects credentials, issues access, applies or
promotes revisions, publishes ports, or reads or edits settings and corporate
policy.

The server reads its own access when it starts and lists only the tools that
access can use. Restart the client after issuing different access.

## When access ends

Access ends at its expiry, when you run `capsem access revoke ID`, and when the
Capsem service restarts. The agent is then refused at once, including on calls
in progress. VMs it launched keep running and stay visible to you, so delete
them when you no longer need them. New access never takes over VMs launched
under earlier access.

An agent keeps the VMs it launched across a stop and start. A running VM that
you add with `--session VM` is different: the agent can run commands in it until
that VM next restarts, and never manages it.

## Results and errors

Successful tools return their result as structured content and as the same
complete JSON in text, so every client can read it. Unknown arguments are
refused. Failures set `isError` and return a category, plus an HTTP status and a
known error `code` when the gateway supplied one. Gateway bodies, tokens and
low-level causes are left out.

`--timeout-ms` is the HTTP deadline (30 seconds by default). `timeout_secs` on
`capsem_vm_exec` and `capsem_vm_run` is the guest command deadline. Set the HTTP
deadline above the guest deadline for long commands. Cancelling a call closes
its request; it does not delete the VM or undo a change the gateway already
accepted. Changes are not retried automatically.

## Access

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_access_get` | none | Read this connection's operations, environment IDs and expiry. |

## VMs

VM tools take the immutable `vm_id` returned by `capsem_vm_create` or
`capsem_vm_list`.

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_vm_create` | `environment_id`, `name?` | Launch a VM from an allowed environment. A name keeps the VM when it stops. |
| `capsem_vm_run` | `environment_id`, `command`, `timeout_secs?` | Run one command in a fresh VM, then delete it. |
| `capsem_vm_exec` | `vm_id`, `command`, `timeout_secs?` | Run a command in a running VM. |
| `capsem_vm_list` | none | List the VMs launched with this access. |
| `capsem_vm_info` | `vm_id` | Read state, environment, resources and telemetry. |
| `capsem_vm_start` / `capsem_vm_stop` | `vm_id` | Start or stop a VM. |
| `capsem_vm_persist` | `vm_id`, `name` | Keep a temporary VM under a name. |
| `capsem_vm_delete` | `vm_id` | Delete the VM and everything stored in it. |
| `capsem_container_status` | `vm_id` | Read the state of the VM's container. |

## Files

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_file_list` | `vm_id`, `path?`, `depth?` | List workspace files. |
| `capsem_file_read` | `vm_id`, `path`, `encoding?`, `offset?`, `max_bytes?` | Read part of a file as UTF-8 or base64. |
| `capsem_file_write` | `vm_id`, `path`, `content`, `encoding?` | Write UTF-8 or base64 bytes. |

## Records

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_vm_logs` | `vm_id`, `grep?`, `tail?`, `max_bytes?` | Read serial and process logs. |
| `capsem_vm_timeline` | `vm_id`, `trace_id?`, `since?`, `limit?`, `layers?` | Read correlated events. |
| `capsem_vm_history` | `vm_id`, `search?`, `limit?`, `offset?` | Read the commands that ran. |
| `capsem_vm_stats` / `capsem_vm_stats_detail` | `vm_id` | Read totals, or the individual events. |

Host logs, panics and triage cover every VM on the computer, so they stay with
the operator: use `capsem support-bundle` or the app.

## Environments and requests

A proposal returns a receipt while you review it with `capsem requests` or in
the app. Keep the same `request_id` when retrying the same proposal.

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_environment_list` | `search?`, `limit?`, `after?` | List the environments in scope. |
| `capsem_environment_get` | `environment_id` | Read an environment and its current revision. |
| `capsem_environment_update` | `environment_id`, `base_revision_id`, `request_id`, `specification`, `reason` | Propose a change. Exactly one VM in scope must be running that environment revision. |
| `capsem_environment_create` | `vm_id`, `request_id`, `specification`, `reason` | Propose a new environment based on the one a running VM uses. |
| `capsem_request_get` | `request_id` | Read the decision and application state of its own proposal. |
| `capsem_request_cancel` | `request_id`, `observed_revision`, `reason` | Withdraw its own pending proposal. |
| `capsem_credential_list` | `vm_id` | List credential bindings approved for a running VM. |
| `capsem_credential_request` | `vm_id`, one of `binding_id` or `binding` | Ask for a credential. Approval returns an opaque reference, never the secret. |

## MCP servers inside a VM

Each VM uses the MCP servers and permissions of its environment and corporate
policy.

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_mcp_server_list` | `vm_id` | List the VM's MCP servers and their status. |
| `capsem_mcp_server_refresh` | `vm_id`, `server_id` | Rediscover one server's tools. |
| `capsem_mcp_tool_list` | `vm_id`, `server_id` | List one server's tools. |
| `capsem_mcp_tool_search` | `vm_id`, `server_id`, `search` | Find tools by name or description. |
| `capsem_mcp_tool_call` | `vm_id`, `server_id`, `tool_id`, `arguments` | Call a tool by its original name, under the VM's policy. |

## Published catalogs

Pass the `catalog` object returned by a list or search when reading an exact
version.

| Tool | Main parameters | Purpose |
| --- | --- | --- |
| `capsem_skill_list` / `capsem_skill_search` | `search`, `limit?`, `after?` | Browse published skills. |
| `capsem_skill_get` | `skill_id`, `version`, `catalog` | Read the verified files of a skill. |
| `capsem_rule_list` / `capsem_rule_search` | `search`, `limit?`, `after?` | Browse published security rules. |
| `capsem_rule_get` | `rule_id`, `version`, `catalog` | Read a rule's definition and parameters. |
| `capsem_mcp_list` / `capsem_mcp_search` | `search`, `limit?`, `after?` | Browse published MCP templates. |
| `capsem_mcp_get` | `mcp_id`, `version`, `catalog` | Read a template's configuration requirements. |

## Agents running inside a VM

An agent inside a VM does not have the tools on this page. It connects to the
VM's own MCP endpoint, which offers:

- the built-in `local__fetch_http`, `local__grep_http`, `local__http_headers`
  and `local__echo` tools;
- the tools of MCP servers its environment configures, as `SERVER__TOOL`;
- `capsem__expose_port`, which publishes a `vm` or `container` port, subject to
  the VM's policy.

It cannot read or propose environments, request credentials, or manage VMs from
there. Those need the host MCP server on this page.
