---
title: MITM Proxy
description: Transparent TLS interception proxy for AI agent traffic inspection.
sidebar:
  order: 15
---

The proxy engine is Capsem's HTTP, DNS, model, and MCP inspection layer. In VM
mode it terminates TLS from the guest. In standalone mode it accepts plaintext
OpenAI-compatible HTTP on an explicit listener. Both adapters normalize
protocol details into `SecurityEvent`, evaluate the same rule rail, forward
allowed requests through a brokered upstream capability, and emit telemetry
through the session ledger capability.

The engine runs in a per-session `capsem-proxy` process with no filesystem or
arbitrary socket authority. The service and VM owner pass it connected
descriptors for traffic, upstream, credentials, policy, telemetry, private
names, MCP, and the ledger. See [Host Process Isolation](/architecture/host-isolation/#shared-proxy-engine).

## Connection pipeline

Each guest HTTPS connection flows through this pipeline:

```mermaid
graph TD
    A["Guest connection<br/>vsock:5002"] --> B["Read metadata prefix<br/>(optional process name)"]
    B --> C["TLS handshake<br/>MitmCertResolver captures SNI"]
    C --> D["Read HTTP request<br/>method, path, headers, body"]
    D --> E["Build SecurityEvent<br/>http + optional model roots"]
    E --> P["Preprocess plugins<br/>credential broker, scanners"]
    P --> F{"Security rules<br/>CEL over SecurityEvent"}
    F -->|Block or unresolved ask| G["403 Forbidden<br/>+ ledger projection"]
    F -->|Allow| Q["Postprocess plugins"]
    Q --> I["Runtime materialization<br/>upstream-safe bytes"]
    I --> J["Upstream TLS connection<br/>(cached per-connection)"]
    J --> K["Forward request"]
    K --> L["Stream response to guest<br/>(inline SSE parsing for AI traffic)"]
    L --> M["Logging plugins<br/>ledger-safe projection"]
    M --> N["Emit telemetry<br/>primary row + security_rule_events"]
```

The proxy uses hyper for HTTP parsing and tokio-rustls for TLS. Each vsock connection can carry multiple HTTP requests via keep-alive -- upstream connections are cached per-connection to avoid re-establishing TLS for each request.

## Capacity, reuse, and overload

One session accepts up to 512 concurrent network clients in this release. The
guest relay, VM owner, upstream grant broker, proxy, DNS sessions, descriptor
floors, and ledger queues all derive their capacities from one embedded runtime
limits contract. This prevents one stage from accepting a burst that the next
stage cannot represent.

An intercepted client connection reuses its upstream HTTP/TLS connection for
keep-alive requests. That sender stays inside the client connection because it
is pinned to the judged target and shares that connection's cancellation and
audit scope; unrelated clients do not borrow it. Independent connections and
VM sessions run concurrently across host cores.

Queues and descriptor grants are bounded. If capacity or required audit
admission is unavailable, the affected operation waits within its deadline or
fails explicitly; it is never reported as a successful benchmark request.
The current limits are product defaults embedded in the binaries and are not
yet user-configurable.

Policy judges model and MCP exchanges, and any body under content inspection,
as complete bodies. All requests of a VM share one memory budget for them,
counted in bytes rather than requests: 128 MiB, plus one request that may
finish beyond it so that growing bodies never block each other. Slow model
turns therefore run side by side. A model response may take as long as the
provider keeps sending and fails after five silent minutes; other complete
bodies must arrive within 60 seconds. Bodies that are only forwarded are not
collected: gzip is decoded in pieces of at most 64 KiB, as fast as the guest
reads them.

Use the official `mitm-load` curve to test one VM through the full supported
client range. Use `mitm-scale` to keep the per-VM work fixed while increasing
the number of independent VMs. The scale collector reports aggregate RPS,
per-VM latency, proportional memory, Capsem CPU, fixture CPU, physical cores,
logical CPUs, request errors, and hidden proxy refusals. A plateau after the
process tree consumes the host CPU budget is host saturation; a plateau before
that point requires investigation for shared serialization.

## Configuration

```mermaid
graph LR
    CA["CertAuthority<br/>(static CA keypair)"]
    POL["Network mechanics<br/>(hot-swappable via RwLock)"]
    DB["ProxyLedger<br/>(typed ledger capability)"]
    TLS["Upstream TLS config<br/>(webpki roots)"]
    PRICE["PricingTable<br/>(embedded JSON)"]
    TRACE["TraceState<br/>(multi-turn linking)"]

    CA --> CFG["MitmProxyConfig"]
    POL --> CFG
    DB --> CFG
    TLS --> CFG
    PRICE --> CFG
    TRACE --> CFG
```

| Field | Type | Purpose |
|-------|------|---------|
| `ca` | `Arc<CertAuthority>` | Static Capsem CA for leaf cert minting |
| `policy` | `Arc<RwLock<Arc<NetworkPolicy>>>` | Hot-swappable network mechanics such as body capture and upstream port handling |
| ledger | `Arc<dyn ProxyLedger>` | Typed admit/flush capability to the session's ledger worker |
| `upstream_tls` | `Arc<rustls::ClientConfig>` | Shared TLS config with webpki root CAs |
| `pricing` | `PricingTable` | Embedded model pricing for cost estimation |
| `trace_state` | `Mutex<TraceState>` | Links multi-turn tool-use conversations by trace_id |
| security rules | `Arc<RwLock<Arc<SecurityRuleSet>>>` | Hot-swappable CEL rules over `SecurityEvent` roots |

## Certificate authority

The proxy mints per-domain TLS certificates on-the-fly, signed by a static Capsem CA.

### Cert minting flow

```mermaid
sequenceDiagram
    participant G as Guest
    participant R as MitmCertResolver
    participant CA as CertAuthority
    participant C as Cache

    G->>R: TLS ClientHello (SNI: github.com)
    R->>C: Lookup github.com
    alt Cache hit
        C-->>R: Arc<CertifiedKey>
    else Cache miss
        R->>CA: mint_leaf("github.com")
        CA-->>R: CertifiedKey [leaf, ca]
        R->>C: Store in cache
    end
    R-->>G: TLS ServerHello + cert chain
```

### Certificate parameters

| Parameter | Value |
|-----------|-------|
| Algorithm | ECDSA P-256 |
| Validity | 24 hours |
| Back-dating | 1 hour (clock skew tolerance) |
| SAN | DNS name of the target domain |
| Extended key usage | ServerAuth |
| Chain | `[leaf, CA]` (2 certificates) |
| CA key source | `crates/capsem-core/resources/ca/capsem-ca.key` (committed, compile-time `include_str!`) |

### Cache behavior

The cache uses double-checked locking: read lock for hits, write lock only on miss with a second check after acquiring the write lock. Concurrent requests for the same domain never mint duplicate certs.

### Why the CA key is public

The MITM proxy CA private key is committed to the repository on purpose. Capsem never intercepts traffic with a secret key: anyone can inspect the CA, the code that uses it, and what the guest trusts.

The key gives no authority outside Capsem. Hosts and browsers do not trust this CA, and you should never install it on a host or in an image used outside Capsem. Inside a guest, it does not authenticate one VM to another: anyone can issue a certificate from it, so services on a private network between VMs need their own trust root.

## Network Mechanics And Security Rules

See [Network Isolation](/security/network-isolation/) for the full security rule
reference. Key properties:

| Property | Behavior |
|----------|----------|
| Network mechanics | Port routing, body capture, decompression, provider metadata, and cache behavior |
| Security authority | `SecurityRuleSet` over normalized `SecurityEvent` fields |
| Default behavior | Built-in defaults compile into normal late-priority rules |
| Conflict resolution | Earlier/lower priority enforcement wins; `block` is absolute once effective |

Network mechanics are hot-swappable via `RwLock`. Each HTTP request snapshots
the `Arc<NetworkPolicy>` for mechanical settings, then builds a normalized
`SecurityEvent`. The shared `SecurityRuleSet` and plugin rail are the only
security decision path.

Runtime and ledger materialization are intentionally separate. Runtime
materialization preserves allowed protocol bytes for upstream, including
resolving broker refs when a real credential is required. Ledger materialization
runs through logging plugins and writes only broker refs, hashes, bounded
previews, typed detections, and plugin execution evidence to `session.db`,
structured logs, service routes, and UI stats.

## HTTP Security Rules

The MITM proxy creates a normalized `SecurityEvent` and evaluates the shared
rule rail. HTTP rules use first-party fields such as `http.host`,
`http.method`, `http.path`, `http.status`, and `http.body`. They can also match
other roots attached to the same event, such as `model.provider`, without
creating a second callback-specific rule.

Example:

```toml
[profiles.rules.block_openai_github]
name = "block_openai_github"
action = "block"
reason = "Block OpenAI organization GitHub writes"
match = 'http.host == "github.com" && http.method == "POST" && http.path.matches("^/openai(/|$)")'
```

Plugin behavior is configured through settings/corp plugin descriptors, not by
calling plugins from CEL rules. Rules decide enforcement and detection over the
typed `SecurityEvent`; plugins run at their declared stages, own their private
filtering/scope, and may mutate the event or ledger payload according to their
contract. For example, credential brokering can capture and materialize
`credential:blake3:*` references without exposing raw credential fields as CEL
roots.

## AI traffic handling

For AI provider domains, the proxy parses SSE response streams inline to extract
structured telemetry. The parser preserves response bytes for the guest and
emits typed model facts into the same security-event rail used by HTTP, DNS,
MCP, file, and process events.

### Provider detection

| Domain | Provider | API paths |
|--------|----------|-----------|
| `api.anthropic.com` | Anthropic | `/v1/messages` |
| `api.openai.com` | OpenAI | `/v1/responses`, `/v1/chat/completions` |
| `generativelanguage.googleapis.com` | Google | `/v1beta/*` |

### SSE parsing pipeline

```mermaid
graph LR
    A["HTTP response body<br/>(chunked)"] --> B["AiResponseBody<br/>(hyper Body wrapper)"]
    B --> C["SseParser<br/>(stateful wire format)"]
    C --> D["ProviderStreamParser<br/>(Anthropic/OpenAI/Google)"]
    D --> E["Vec&lt;LlmEvent&gt;<br/>(accumulated)"]
    E --> F["collect_summary()<br/>(pure function)"]
    F --> G["StreamSummary<br/>(text, tools, tokens, cost)"]
```

Parsing runs inline during `poll_frame()` -- response bytes pass through unchanged to the guest with zero added latency.

### Normalized event types

| Event | Fields | Description |
|-------|--------|-------------|
| `MessageStart` | `message_id`, `model` | Stream began |
| `TextDelta` | `index`, `text` | Incremental text output |
| `ThinkingDelta` | `index`, `text` | Reasoning/chain-of-thought output |
| `ToolCallStart` | `index`, `call_id`, `name` | Model invoked a tool |
| `ToolCallArgumentDelta` | `index`, `delta` | Incremental tool call JSON arguments |
| `ToolCallEnd` | `index` | Tool call arguments complete |
| `ContentBlockEnd` | `index` | Content block finished |
| `Usage` | `input_tokens`, `output_tokens`, `details` | Token usage update (details: `cache_read`, `thinking`, etc.) |
| `MessageEnd` | `stop_reason` | Stream finished (`EndTurn`, `ToolUse`, `MaxTokens`, `ContentFilter`) |
| `Unknown` | `event_type`, `raw` | Unrecognized SSE event (logged, not parsed) |

### Tool call origin classification

| Origin | Criteria | Example |
|--------|----------|---------|
| `native` | Default for tool names without `__` | `write_file`, `bash` |
| `local` | Matches `is_builtin_tool()` | `fetch_http`, `grep_http`, `http_headers` |
| `mcp_proxy` | Name contains `__` (MCP namespace separator) | `github__list_repos` |

### Cost estimation

Model pricing is loaded from the compact Capsem runtime ledger at `config/data/genai-prices.json` (embedded at compile time via `include_str!`). The ledger is transformed from `pydantic/genai-prices` with `just update-prices`, and model lookup uses the upstream `match` clauses without fuzzy fallback.

## Trace state correlation

The `TraceState` tracks multi-turn agent conversations across request/response cycles:

```mermaid
sequenceDiagram
    participant Agent
    participant Proxy
    participant State as TraceState

    Agent->>Proxy: Request (no tool_responses)
    Note over Proxy: New trace_id = UUID
    Proxy->>State: Register tool call_ids
    Proxy-->>Agent: Response (stop: ToolUse, calls: [A, B])

    Agent->>Proxy: Request (tool_responses for A, B)
    Proxy->>State: Lookup call_ids [A, B]
    Note over State: Found trace_id from previous turn
    Proxy->>State: Register new call_ids [C]
    Proxy-->>Agent: Response (stop: ToolUse, calls: [C])

    Agent->>Proxy: Request (tool_responses for C)
    Proxy->>State: Lookup call_id [C]
    Proxy-->>Agent: Response (stop: EndTurn)
    Proxy->>State: Complete trace (cleanup)
```

All `model_calls` rows in the same trace share a `trace_id`, enabling per-turn cost and token aggregation.

## Telemetry emission

Telemetry is emitted asynchronously after the response body completes (not during streaming):

| Event type | When | Data |
|-----------|------|------|
| `NetEvent` | Every HTTP request | Domain, method, path, status, bytes, latency, decision, compact display fields, body blob references |
| `ModelCall` | AI provider requests only | Provider, model, tokens, cost, tool calls, text content, trace_id |

The `TelemetryBody` wrapper around the hyper response body triggers `tokio::spawn(emitter.emit())` when the body stream reaches EOF.

## Performance

| Optimization | Mechanism |
|-------------|-----------|
| Connection reuse | Upstream `reqwest` sender cached per-connection for keep-alive |
| TLS session reuse | Shared `rustls::ClientConfig` with webpki roots |
| Cert caching | Double-checked locking; each domain minted once |
| Inline parsing | SSE parsing runs in `poll_frame()`, zero-copy passthrough |
| Async telemetry | DB writes happen on a dedicated thread; never blocks the proxy |
| Policy snapshots | `Arc` clone per request avoids holding the `RwLock` during I/O |

## Key source files

| File | Purpose |
|------|---------|
| `capsem-core/src/net/mitm_proxy/` | Connection handling, HTTP forwarding, telemetry hooks, and proxy pipeline |
| `capsem-core/src/net/cert_authority.rs` | CA loading, leaf cert minting, cache |
| `capsem-core/src/net/policy.rs` | Network mechanics: ports, capture, decompression, routing, cache settings |
| `capsem-core/src/net/policy_config/` | Settings/corp config parsing into network mechanics and `SecurityRuleSet` |
| `capsem-core/src/security_engine/` | `SecurityEvent`, `SecurityRuleSet`/CEL evaluation, plugins, endpoint DTOs |
| `capsem-core/src/net/ai_traffic/` | SSE parsing, provider parsers, events, pricing |
| `capsem-core/src/net/ai_traffic/mod.rs` | TraceState for multi-turn linking |
| `crates/capsem-core/resources/ca/capsem-ca.key`, `crates/capsem-core/resources/ca/capsem-ca.crt` | Static ECDSA P-256 CA keypair |
