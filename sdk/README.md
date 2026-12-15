# Capsem gateway SDKs

The Rust gateway contracts produce [OpenAPI](specification/openapi.json), then
generated operations and typed models for [Python](python/README.md),
[TypeScript](typescript/README.md), and [Rust](rust/README.md). The small
`Hypervisor` and `VM` facades share those operations. The web UI uses TypeScript;
the TUI uses Rust. Python and Node.js clients discover the local service when
constructed without connection arguments; Rust uses `Hypervisor::local()`.
Remote and browser clients take a complete HTTP(S) URL and bearer token.

| Interface | Methods |
| --- | --- |
| Hypervisor | `info`, `list`, `create`, `run`, `purge`, `log`, `update`, `restart` |
| Operator request review | `requests.list/info/resolve` |
| Agent debugging | `debug.panics/triage` |
| Private networks | `networks.create/list/inspect/delete/logs` |
| Published MCP catalog | `mcps.list/get` on `Hypervisor` |
| VM | `info`, `exec`, `persist`, `start`, `stop`, `pause`, `resume`, `delete`, `fork` |
| VM inspection | `log`, `history`, `timeline` |
| VM MCP | `mcps`, `mcp_tools`, `refresh_mcp_server`, `call_mcp_tool` (TypeScript `mcpTools`, `refreshMcpServer`, and `callMcpTool`) |
| VM files | `files.list/read/write` |
| VM networks | `networks.list/attach/detach` |
| VM stats | `stats.summary`, `stats.details` |
| VM container | `container.status` |
| VM ports | `ports.open/list/close` |

Rust accesses the nested resources as methods, for example
`vm.stats().details().await?`. `info` combines versions, VM assets and update
state at the hypervisor level, and AI/model/MCP, network and files at the VM
level. `stats.details` returns model usage and typed model, tool, network, DNS,
file, process, audit and credential events, plus captured bodies. It is the
gateway's `/vms/{id}/stats/detail` response.

`stats.details().interactions` is the shared interaction report for all three
SDKs. Its `items` have stable ledger event IDs, parent model event/call IDs,
trace/turn IDs, and a typed `content` variant: request preview, assistant message,
tool call, or tool result. Message blocks distinguish text and reasoning. Tool
calls retain their origin, server, decision and structured arguments; results
retain structured content and the error flag when the ledger recorded it.
Observed MCP JSON-RPC envelopes are retained separately as `request`/`response`;
`arguments` and result `payload` expose the actual tool arguments and result.

Captured payloads distinguish native JSON (including JSON null), text and raw
content. Their status is `complete`, `truncated` or `unknown`. Preview fields
have unknown completeness because the existing ledger does not retain their
original lengths. Truncated bodies remain raw even if their prefix parses as
JSON; malformed JSON and unparsed content retain explicit reasons. Request
previews are not inferred user messages. Assistant items are retained content
fragments, not reconstructed provider message boundaries.

The report contains the latest 200 non-tool-call model items and 200 tool calls,
sorted chronologically, plus the existing bounded body captures. Model tool
calls come from `tool_calls` once; continuation results come from `model_items`.
A call's embedded result uses only its own stored preview. Provider call IDs
are scoped: correlate them with trace/model IDs, never by call ID alone. A null
parent event ID can mean the parent row is no longer retained. Existing stats
event fields remain available while the UI migrates to this shared contract.

Results retain gateway semantics. Guest exec preserves separate `stdout` and
`stderr` lanes. Each field is an `ExecOutput` whose
`encoding` is `utf8` or `base64`, so arbitrary bytes remain exact. A successful
create/start acknowledges launch, and an exec request waits for the guest to become ready.
File access requires a running VM's security ledger. A restart acknowledgement
requires explicit reconnection with new credentials. No mutation is retried.

`run` executes a command in a temporary VM and accepts its own CPU, memory,
environment and guest deadline. Omitted CPU and memory take the service
defaults (4 CPUs, 12 GiB). `debug.panics` and `debug.triage` provide typed host
diagnostics, including one VM's session ledger. The VM MCP methods inspect the
servers applied to a running sandbox and preserve the native JSON arguments
and results on tool calls. Search live definitions with `mcp_tools(server_id, search=…)`
in Python, `mcpTools(serverId, {search})` in TypeScript, or `search_mcp_tools`
in Rust.

VM creation accepts a top-level OCI image, command, environment, and typed
`Registry`. The VM remains the workload's private runtime.
The create request returns after the service reports workload readiness;
`vm.container` exposes read-only diagnostic status. `vm.ports.open` creates a
plain host-loopback listener by default; `authenticate=true` selects the
existing browser-authentication flow. The SDK infers the container or VM target.
Port objects can be listed and closed without exposing wire request enums.

Private network operations use authenticated gateway HTTP and immutable network
IDs; VM creation accepts typed objects returned by the network resource.
Mounts remain deferred.

The separately installed [`@capsem/mcp`](../mcp/typescript/README.md) package
uses the TypeScript SDK to present these resources to AI agents over stdio. It
requires an explicit gateway URL, bearer token, and HTTP transport timeout; the
native Capsem installer does not install Node.js or download the npm package.

The [`inspect-capsem-sandbox`](../integrations/inspect-ai/README.md) extension registers a `capsem`
`SandboxEnvironment` for [Inspect AI](https://inspect.aisi.org.uk/) backed by
the Python gateway SDK (`SdkCapsemController`).

## Credential injection

Register material on the host with an exact HTTPS origin and a header or query
parameter. The registry returns the binding ID, storage mode, and an opaque
reference.

```python
import os
from capsem import Hypervisor
from capsem.models import CredentialHttpBinding, HttpCredentialPlacementHeader

binding = CredentialHttpBinding(
    origin="https://tickets.example",
    placement=HttpCredentialPlacementHeader(kind="header", name="authorization"),
)
async with Hypervisor(url, gateway_token) as hv:
    credential = await hv.credentials.inject(
        binding, os.environ["TICKET_API_TOKEN"], storage="memory"
    )
```

TypeScript uses `hv.credentials.inject(binding, value, {storage: 'memory'})`.
Rust uses `hv.credentials().inject(binding, value, storage)`. The HTTP operation
is `POST /credentials/inject` with `binding`, `value` and `storage`.

Add the binding ID to a saved environment to authorize its launches. An agent
can request access for its running sandbox through `capsem_request_credential`.
Repeat requests return the existing review or the approved reference. The proxy
checks the active sandbox, origin, and placement whenever it uses the reference.

File mode uses an owner-only atomic store. Memory mode retains material for
the service lifetime. Both modes keep material in the host credential store.

Startup can import explicit bindings from an owner-only regular JSON file named
by `CAPSEM_CREDENTIAL_INJECTION_FILE`. Reloading the same entry reuses its binding.

```json
{"credentials":[{"binding":{"origin":"https://tickets.example","placement":{"kind":"header","name":"authorization"}},"value":"HOST_SECRET","storage":"memory"}]}
```

Each entry selects its storage mode. Keep the input outside guest workspaces.

The long-term credential storage model remains open in
[#343](https://github.com/google/capsem/issues/343), including Windows DPAPI,
macOS encryption at rest and user/system service or injected deployments.
## Oversight

Citadel inventories SDK source, including checked-in generated files. Python
and TypeScript sources share the 300-line ceiling; Rust shares the 1,000-line
ceiling. SDK oversized-file debt is prohibited. Adversarial guard tests verify
that removing SDK roots, coverage, generation checks or CI ownership fails.

The fast gate checks generator drift, Python Ruff/ty/tests/package builds and
TypeScript ESLint/strict Node/browser types/tests/package builds. Rust inherits
workspace warnings-as-errors, Clippy, tests and doctests, with a 97% crate
coverage floor and the shared coverage headroom ratchet. Python and TypeScript
have 90% coverage floors; generated source remains measured. CI publishes
separate SDK coverage components.

## Acceptance fixtures

These Ironbank tests use disposable services and explicit gateway credentials:

- `test_braavos_sdk.py`: all three SDKs, authentication, MCP and host
  diagnostic resources, name resolution,
  stopped workspace files and file-access refusal.
- `test_sdk_live.py`: Python and TypeScript create/exec, exact binary transfer,
  fork isolation, stop/start, pause/resume and deletion on Apple VZ.
- `test_sdk_model.py`: Python inspection of a real VM's model/tool interaction
  against the hermetic upstream, file output, token totals and priced usage.
- `test_sdk_restart.py`: Python and TypeScript acknowledged launchd restart,
  new process identities/token, explicit reconnection and unchanged stopped VM.

The fixture layer owns local binaries, VM assets and teardown. SDK
drivers communicate only over HTTP. Native macOS acceptance does not establish
Linux supervisor or KVM behavior; those platform owners retain their own gates.
