# Service and Guest Protocols

Read this reference before changing the service/process topology, CLI or MCP
execution paths, gateway or service routes, host IPC, vsock framing or ports,
or any guest agent binary.

## Service architecture

**All VM operations go through a single path.** There is no direct VM boot -- every entry point routes through capsem-service to capsem-process.

```
AI Agent  -> @capsem/mcp (stdio) -> authenticated gateway HTTP -> capsem-service
User      -> capsem CLI (SDK)    -> authenticated gateway HTTP -> capsem-service
Frontend  -> capsem-gateway (TCP)-> HTTP/UDS -> capsem-service
Tray app  -> capsem-gateway (TCP)-> HTTP/UDS -> capsem-service
                                                     |
                                        capsem-process (per-VM, UDS IPC)
                                                     |
                                         +-----------+-----------+
                                         |           |           |
                                    vsock:5000  vsock:5001  vsock:5005
                                    (control)  (terminal)  (exec output)
                                         |           |           |
                                         +-----guest agent------+
```

**Entry points for exec:**
- `capsem exec <id> "cmd"` -> authenticated gateway `/vms/{id}/exec` -> service -> process IPC -> vsock
- `capsem run "cmd"` -> authenticated gateway `/run` -> service -> provision + exec + destroy
- MCP `capsem_vm_exec` / `capsem_vm_run` -> authenticated gateway HTTP -> same service path

**Entry point for interactive shell:**
- `capsem shell [id]` -> capsem-tui -> authenticated gateway HTTP -> service
  `/vms/{id}/stream` -> owner IPC `StartTerminalStream` -> vsock:5001.
  The CLI and TUI attach through the service stream; they do not dial a VM owner socket.

### IPC protocols

| Layer | Protocol | Socket |
|-------|----------|--------|
| Frontend/Tray -> gateway | HTTP/1.1 over TCP | `127.0.0.1:19222` (Bearer token auth) |
| Gateway -> service | HTTP/1.1 over UDS | `~/.capsem/run/service.sock` |
| CLI -> gateway | Rust SDK HTTP/WebSocket over TCP | runtime gateway URL and Bearer token |
| CLI local administration -> service | HTTP/1.1 over UDS | status/asset reads and startup only |
| SDK/npm MCP -> gateway | HTTP/1.1 over TCP | explicit gateway URL (Bearer token auth) |
| Service -> process | bounded, named MessagePack over UDS (after a MessagePack Hello) | `~/.capsem/run/instances/{id}.sock` |
| Process -> guest agent | Binary frames over vsock | ports 5000 (control), 5001 (terminal), 5004 (lifecycle), 5005 (exec) |

Internal typed messages use named MessagePack records and binary byte fields
(`serde_bytes`), not positional enums or JSON byte arrays. Byte streams prefix
each record with a bounded four-byte big-endian payload length. The foundation
IPC channel preserves partial reads across cancellation and serializes whole
frame writes; protocol version and schema hash are checked during Hello.
Guest control and framed exec lanes use the same encoding convention in
`capsem-proto`. Operating-system PTYs themselves still carry terminal bytes.

The browser/SDK `capsem.stream.v3` and held-console bridge use the shared
`capsem-proto::stream` named MessagePack contract. Byte payloads use binary
fields; control/status types are exported through the Rust OpenAPI contract
and generated SDK models/validators. WebSocket supplies record boundaries;
the console socket adds the standard bounded u32-BE length prefix. Shared
fixtures verify the Rust, TypeScript and Python adapters. The retired v2
channel-byte/JSON codec and console d/w payloads are not accepted.

The CLI discovers the local gateway from `gateway.port` and `gateway.token`
beside its administration socket. `CAPSEM_GATEWAY_URL` and
`CAPSEM_GATEWAY_TOKEN` explicitly select a gateway; remote endpoints require
an explicit token. Missing or invalid credentials fail closed. SDK transport
owns URL encoding, finite request deadlines, HTTP errors and streaming; it
never replays a failed mutation through the service socket.

### Service HTTP API

The service and gateway expose one explicit route table. Unknown routes must
return 404; do not add compatibility aliases or generic gateway forwarding. The full
contract lives in `web/docs/src/content/docs/architecture/service-api.md`; the
common session routes are:

Every method/path pair is also locked in `config/public-surface.toml`.
`tests/test_public_surface_contract.py` derives the Axum route table and fails
on any unapproved addition, removal, rename, method change, or count drift.
Do not update that ledger merely to make a test green; changing the HTTP
surface requires explicit product/API approval.

| Method | Path | Purpose |
|--------|------|---------|
| POST | `/vms/create` | Create a session from the one runtime, sized by request flags |
| GET | `/vms/list` | List sessions and status metadata |
| GET | `/vms/{id}/info` | Session identity, config, and diagnostics |
| GET | `/vms/{id}/status` | Hot in-memory runtime state and counters |
| POST | `/vms/{id}/exec` | Execute command, return stdout/stderr/exit_code |
| POST | `/run` | One-shot create + exec + destroy through the same service path |
| POST | `/vms/{id}/stop` | Stop a running session |
| POST | `/vms/{id}/pause` | Pause/suspend a running session |
| POST | `/vms/{id}/start` | Start a stopped session |
| POST | `/vms/{id}/resume` | Resume a paused/stopped session |
| POST | `/vms/{id}/save` | Save current session state |
| POST | `/vms/{id}/fork` | Fork a session into reusable state |
| DELETE | `/vms/{id}/delete` | Destroy session and wipe state |
| POST | `/purge` | Delete defunct/incompatible service state |
| GET/POST | `/vms/{id}/files/content` | Download/upload exact file bytes through the audited boundary |
| GET | `/vms/{id}/files/list` | List guest files |
| GET | `/vms/{id}/logs` | Serial/boot logs |

### MCP tools (`@capsem/mcp`)

MCP tools are named `capsem_<noun>_<verb>`: VM lifecycle and execution, files,
records, environment proposals, credentials, a VM's MCP servers, and published
catalogs. Each serves delegated access only, so operator work (host logs, images,
networks, ports, approvals) has no tool. Raw SQL inspection tools are not part of
the product surface; telemetry access must use typed routes.

## Host-guest communication

All host-guest communication flows through capsem-process via vsock. There is no direct vsock access from any other host binary.

```
Interactive shell:  capsem-process -> vsock:5001 <-> Guest PTY (bash)
Exec command:       capsem-process -> vsock:5000 (Exec cmd) -> Guest agent
                    capsem-process <- vsock:5005 (stdout)    <- Guest child process
                    capsem-process <- vsock:5000 (ExecDone)  <- Guest agent
File I/O:           capsem-process -> vsock:5000 (FileWrite/FileRead) <-> Guest agent
```

Terminal I/O flows through vsock port 5001 (raw PTY bytes). Exec output flows on a dedicated port 5005 connection -- completely separated from the interactive terminal. File I/O uses port 5000 (control channel).

Serial console stays active for kernel boot logs. Terminal I/O switches to vsock once the guest agent sends `Ready`.

### Vsock ports

| Port | Purpose |
|------|---------|
| 5000 | Control messages (resize, heartbeat, exec commands, file I/O) |
| 5001 | Terminal data (PTY I/O) |
| 5002 | MITM proxy and framed guest MCP endpoint |
| 5004 | Lifecycle commands (suspend; deprecated shutdown frames ignored, capsem-sysutil) |
| 5005 | Exec output (direct child process stdout, on demand) |

## Guest agent architecture

### Browser requests

Graphical and terminal workloads use the same `xdg-open`/`BROWSER` helper.
The runtime mounts the read-only sysutil helper and `/run/capsem-browser`
socket directory into every workload. Its bounded datagrams carry the shared
MessagePack `OpenUrl` record to the agent's serialized control writer, with
one outstanding browser credit. The helper has no host process authority.

The VM owner validates HTTP(S), size and absence of embedded credentials,
then retains only the latest `BrowserRequest`. Metadata observers deliver it
to `/vms/list`, session info and gateway overview, even without a terminal or
graphical viewer. It is separate from terminal state and is not persisted as
host session metadata. Request diagnostics redact the URL.

The native desktop shell opens fresh requests from its active session in the
client's system browser. Attachment and session switches baseline the retained
request rather than replaying an old login; repeated or stale snapshots do not
reopen it. The explicit Open browser action remains available for retry. Browser
clients need this user gesture for popup policy, and the TUI uses `Alt+b`.
Remote gateways must never open a browser on their server. Reuse this rail
instead of Xpra-specific popups or terminal escape-code side effects.

All guest binaries live in `crates/capsem-agent/` and are cross-compiled for `aarch64-unknown-linux-musl` (and `x86_64-unknown-linux-musl`). Deployed chmod 555 (read-only) into the initrd at `/run/`.

### capsem-pty-agent (main agent)

Single-threaded, sync Rust binary (no tokio). Launched by capsem-init after filesystems are mounted.

**Boot sequence:**
1. Connect to host on vsock:5001 (terminal) and vsock:5000 (control)
2. Send `GuestToHost::Ready` with agent version
3. Boot handshake: receive `BootConfig` (clock sync), then `SetEnv`/`FileWrite` messages, then `BootConfigDone`
4. Apply env vars, write files, set hostname from `CAPSEM_VM_NAME`
5. Open PTY pair, fork bash on the slave side
6. Send `GuestToHost::BootReady` + `BootTiming` (parsed from capsem-init's JSONL)
7. Enter bridge loop

**Runtime -- two loops running concurrently:**
- **bridge_loop** (main thread): polls master PTY, forwards output to vsock:5001. Spawns a dedicated thread for the reverse direction (vsock -> PTY). Pure bidirectional byte bridge with no scanning or filtering.
- **control_loop** (background thread): reads vsock:5000, handles `Resize` (set winsize + SIGWINCH), `Ping`/`Pong` heartbeat, `Exec` (spawns background thread for direct child process), `FileWrite`/`FileRead`/`FileDelete`, and `Shutdown`.

**Exec mechanism:** spawns `bash -c '<cmd> 2>&1'` as a direct child process (not via PTY). Connects to host on vsock:5005, sends `ExecStarted { id }` handshake, then streams child stdout to the exec port. Exit code comes from `waitpid`, sent as `ExecDone { id, exit_code }` on vsock:5000. Runs in a background thread so control_loop stays responsive to heartbeats during long commands.

**Shutdown handler:** `sync()` -> `SIGTERM` bash -> wait `SHUTDOWN_GRACE_SECS` (defined in `capsem-proto`) -> `SIGKILL` (interactive bash ignores SIGTERM) -> break. The bridge loop cleanup then sends SIGHUP + waitpid to reap the child.

### capsem-sysutil (guest suspend helper)

Busybox-pattern binary dispatching on `argv[0]`. Symlinked by capsem-init:
- `/usr/local/bin/suspend` -> `/run/capsem-sysutil`

Opens its own vsock:5004 connection (independent of capsem-pty-agent) and sends `GuestToHost::SuspendRequest`. Shows a countdown (`SHUTDOWN_GRACE_SECS + 1` seconds) before sending. `shutdown`, `halt`, and `poweroff` return an error; `reboot` remains unsupported. The host ignores old `GuestToHost::ShutdownRequest` frames for wire compatibility.

**Suspend flow (end-to-end):**
```
Guest: suspend -> capsem-sysutil -> vsock:5004 -> capsem-process
  capsem-process: reads SuspendRequest -> sends ProcessToService::SuspendRequested to service
  capsem-process: saves VM state and exits cleanly
  capsem-service: marks persistent VM suspended for resume
```

### capsem-net-proxy

Listens on localhost:10443 inside the guest. iptables redirects all port 443 traffic here. Each connection is bridged to host vsock:5002 where the network intercept handles TLS termination, protocol parsing, and handoff to the security engine.

### capsem-mcp-server

Guest MCP relay. Reads MCP JSON-RPC on stdin/stdout and carries it to the host MITM MCP endpoint as framed records over vsock:5002.
