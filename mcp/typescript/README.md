# Capsem MCP

An MCP stdio server backed by `@capsem/sdk` and authenticated gateway HTTP.
It does not discover or start local services and never reads Capsem UDS or VM
runtime state directly.

```sh
npm install --global @capsem/mcp
```

Node.js is an explicit prerequisite; native Capsem installation does not install
Node or download this package.

Issue access to one or more saved environments:

```sh
capsem access grant my-environment --expires-in 8h
```

The command prints a ready-to-paste configuration for Claude Code and Codex.
For Claude Code it looks like this:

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

Only `CAPSEM_AGENT_CAPABILITY` carries the secret. It is shown once, belongs to
this host process, and must not be passed to a VM, a container or a tool
argument. Token files, `CAPSEM_GATEWAY_TOKEN` and credential arguments are not
supported. Expiry, `capsem access revoke ID` and a service restart end the
access; there is no operator fallback.

stdout is reserved for MCP protocol messages. Startup diagnostics name the
offending option, never its value, and are written to stderr.

At startup the server reads its own access and registers only the tools that
access can use: launching and managing VMs from the named environments, running
commands, transferring files, reading records, proposing environment changes and
credentials for operator review, calling MCP tools inside a VM, and browsing
published skills, rules and MCP templates. It offers no operator tools: host
logs, images, networks, ports, approvals, settings and corporate policy are not
reachable with delegated access.

The MCP servers inside a VM come from its environment and corporate policy.
See the [tool guide](https://docs.capsem.org/usage/mcp-tools/) and the
[schema reference](https://docs.capsem.org/reference/mcp/).

Successful calls return `structuredContent` and the same complete JSON as text.
Unknown arguments are errors. Failures set `isError` and return an error kind,
with an HTTP status and known `code` when available, without response bodies or
low-level causes.

`--timeout-ms` bounds the SDK's HTTP request. Tool parameters named
`timeout_secs` bound guest execution. Cancellation closes the local request but
does not delete a VM or reverse a mutation already accepted by the gateway;
mutations are never retried automatically.

For development, build the SDK and this package, then run `pnpm prewarm:packed`
before `pnpm run test:mcp`. Prewarming installs
the actual local tarballs in a temporary runtime-only consumer to cache their
dependencies. The acceptance test installs offline with scripts disabled,
checks archive/source/installed payloads and drives the packed executable over
stdio. Both temporary consumers are removed. Set `NPM_CONFIG_CACHE` to select
an isolated npm cache. The gate declares prewarming outside its network sandbox.
