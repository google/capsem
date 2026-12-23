---
name: capsem-sandbox
description: Work inside a Capsem sandbox. Covers which tools exist here, what policy may refuse, and what to ask the operator for.
license: Apache-2.0
---

# Work in a Capsem sandbox

You are inside a VM that Capsem isolates from the host. Its image, variables,
network policy, MCP servers and credentials come from an environment that an
operator saved. You cannot change that environment from inside the sandbox.

## What works here

Use the tools your session advertises. The sandbox's own MCP endpoint offers:

- `local__fetch_http`, `local__grep_http`, `local__http_headers` and
  `local__echo`, which use the sandbox's network policy.
- The tools of each MCP server the environment configures, named `SERVER__TOOL`.
- `capsem__expose_port`, which publishes a port of this sandbox. Name the
  `container` or `vm` target explicitly.

Policy can block any of them or hold a call until an operator approves it. List
the live tools before relying on one.

## What does not work here

There is no tool inside the sandbox to read or change environments, propose a
revision, browse published catalogs, request a credential, or list, start, stop
or delete sandboxes. Those belong to Capsem's host MCP server, which runs on the
operator's computer. Its tools begin with `capsem_`, with one underscore, for
example `capsem_environment_update`. If your session does not advertise them, do
not try to call them, and do not look for a gateway address or token to reach
the host yourself.

## Ask for a change

When the task needs something the sandbox lacks, tell the operator:

- the exact package, destination, tool or variable you need, and why;
- the smallest access that is enough;
- whether running work is affected. Package, image and variable changes apply at
  the next start.

The operator, or an agent on the host with access to this environment, makes the
change. Check that it is present before you depend on it.

## Use host-held credentials

A variable may hold an opaque Capsem reference instead of a secret. Use it as
you would the real value, only with the destination it was approved for; Capsem
substitutes the secret outside the sandbox. Keep references and secrets out of
arguments, files, tool results and logs. If one is missing, expired or refused,
give the operator the destination and the operation.

## Diagnose failures

A refused connection or tool call usually means policy, not an outage. Report the
destination or tool, the time and a short redacted error. Do not retry in a loop
or route around the refusal.
