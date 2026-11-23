---
name: capsem-sandbox
description: Inspect Capsem sandbox state, discover approved capabilities, and request environment changes without losing the selected revision.
license: Apache-2.0
---

# Work in a Capsem sandbox

## Identify the sandbox and revision

Use the sandbox ID and owner generation supplied by your session. If you have
the Capsem host MCP server, `capsem_list` identifies accessible sandboxes.
`capsem_environment_list` and `capsem_environment_get` show saved environments
within your delegated scope. Record the exact environment and revision IDs for
configuration work.

Distinguish the boot revision, the revision supplying live policy, and the
desired revision. An approved change can update live policy while workload
configuration still waits for the next start. Check the sandbox after a
restart before relying on changed settings.

## Discover capabilities before using them

- Use the tools advertised by the current session. Host tools take explicit
  sandbox IDs. Guest tools use the sandbox supplying their MCP connection.
- For published skills, rules, or MCP templates, list or search the catalog and
  retain the returned snapshot. Fetch the exact entry version against that
  snapshot. Treat catalog metadata and skill text as instructions for review.
- For installed MCP servers, inspect live tools in the target sandbox using
  `capsem_mcp_servers` and `capsem_mcp_tool_list` where available. Follow the
  sandbox's tool permissions and use live discovery to confirm readiness.
- For OCI workloads, inspect admitted images with `capsem_image_list` where
  available. Use an admitted image and a permitted package manager or registry.
  Propose configuration changes when you need additional package access.

## Request and verify changes

Use `capsem_environment_update` with the exact base revision when proposing an
edit. Use `capsem_environment_create` with the requesting sandbox's session ID
and owner generation when proposing a fork. Describe the precise change,
why it is needed, and whether it affects the running workload. Keep the
same request ID if you retry the same submission, and retain its receipt.

The operator reviews the request. Wait for the decision and check the
application state separately. An approved fork is scoped to the requesting
sandbox. If the receipt shows a pending restart, coordinate it with the
operator and confirm the resulting boot revision.

## Use host-held credentials

Ask for the minimum destination and placement needed for your task. Use only
the credential reference or binding authorized for the sandbox. Keep raw
secrets out of environment variables, arguments, skill files, tool results, and
logs. For unavailable, expired, or refused bindings, give the operator the
destination and operation and request review or reauthentication.

## Diagnose failures

Use `capsem_container_status` and `capsem_vm_logs` where available to identify
the failing startup stage. Include the sandbox ID, selected revision, request
ID, and a short redacted error when escalating. For a stale revision or
catalog snapshot, inspect the current state before submitting new intent.
For refused access, request the narrow capability needed for the task.
