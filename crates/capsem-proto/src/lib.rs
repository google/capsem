//! Capsem protocol types for host/guest communication over vsock.
//!
//! Defines disjoint `HostToGuest` and `GuestToHost` message enums with
//! MessagePack framing with no platform dependencies for macOS and aarch64-linux-musl.
//!
//! # Security invariant (RFC T14)
//!
//! The host only deserializes `GuestToHost`. The guest only deserializes
//! `HostToGuest`. This is enforced at the type level by having separate
//! encode/decode function pairs.

pub mod approval;
pub mod browser;
pub mod catalogs;
pub mod credential_login;
pub mod credential_reference;
pub mod dns_session;
mod exec_stream;
mod file_path;
pub use file_path::{validate_file_path, validate_file_path_safe};
pub mod forensic;
pub mod framing;
pub mod gateway_grant;
pub mod guest_env;
pub mod handshake;
pub mod host_session;
pub mod ipc;
pub mod ledger;
pub mod ledger_control;
pub mod ledger_counters;
pub mod mcp;
pub mod mcp_aggregator;
pub mod mcp_contracts;
pub mod mcp_worker;
pub mod poll;
pub mod preparation;
pub mod privatelink;
pub mod proxy_control;
pub mod proxy_credentials;
pub mod proxy_mcp;
pub mod proxy_metrics;
pub mod proxy_policy;
pub mod proxy_private_names;
pub mod proxy_trace_hints;
pub mod repeated;
pub mod router;
mod sparse;
pub mod stream;
pub mod terminal;
pub mod upstream_grant;
mod wire_bytes;

/// Where the guest mounts the host-visible workspace share: every VM sees its
/// workspace at this path.
pub const GUEST_WORKSPACE: &str = "/root";

/// Linux on x86_64 saves and restores the workspace server's open files with
/// the machine. Apple's server cannot, so a macOS restore would break files
/// programs hold open (https://github.com/google/capsem/issues/378), and KVM
/// on arm64 has no checkpoint. Clients and owners share this one answer.
pub fn warm_suspend_available() -> bool {
    cfg!(all(target_os = "linux", target_arch = "x86_64"))
}

pub const WARM_SUSPEND_UNAVAILABLE: &str =
    "warm suspend is disabled on this platform; use persistent stop/start instead (saved checkpoints are preserved)";

pub use exec_stream::{
    read_exec_input, read_exec_output, write_exec_input, write_exec_output, write_exec_output_data, ExecInputFrame,
    ExecOutputChannel, ExecOutputFrame, ExecOutputProtocol, EXEC_STDIN_WINDOW, MAX_EXEC_DATA_BYTES,
};
pub use handshake::{HandshakeError, Hello};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Maximum size of a single control message frame (2 MiB).
///
/// The service file API supports a 1 MiB black-box round trip through the
/// guest control channel. Keep this bounded, but large enough that legitimate
/// file import/export requests do not tear down the agent control stream.
pub const MAX_FRAME_SIZE: u32 = 2 * 1024 * 1024;
/// Maximum number of env vars allowed during boot handshake.
pub const MAX_BOOT_ENV_VARS: usize = 128;
/// Maximum number of env vars one request may set. Capsem adds up to two of its
/// own, the time zone and the workload marker, and the guest drops what comes
/// after `MAX_BOOT_ENV_VARS`.
pub const MAX_REQUEST_ENV_VARS: usize = MAX_BOOT_ENV_VARS - 2;

/// Maximum number of files allowed during boot handshake.
pub const MAX_BOOT_FILES: usize = 64;

/// Wire-protocol version for the MessagePack IPC channel and the vsock
/// control bridge. Bumped on any breaking change to
/// `{ServiceToProcess, ProcessToService, HostToGuest, GuestToHost}` or
/// to the framing of either transport.
///
/// `1` since the Hello handshake (W3) added framing to every typed channel
/// and a typed Hello frame to the vsock control port.
/// Pre-W3 binaries fail decode within 1 second.
/// Version 2 adds router flow keys tied to the owner generation.
/// Version 4 links VMs to a network switch and admits only TCP by handoff.
/// Version 5 plugs one cable per network and removes the private TCP handoff.
/// Version 6 names the namespace a publication connects to.
/// Version 7 replaces native-endian unbounded host IPC with bounded,
/// big-endian length-prefixed MessagePack and binary byte payloads.
/// Version 8 adds framed exec stdin/EOF, separated output lanes and reliable
/// host cancellation. Version 9 adds owner-scoped HTTP preview declarations,
/// credentials and descriptor handoff admission. Version 10 omits default
/// fields from named MessagePack maps while decoding their absence as defaults.
/// Version 11 removes the workspace snapshot status query and the unused
/// service-to-owner freeze messages, and adds `CloneState` for forks.
/// Version 12 makes cloning a coordinator operation bracketed by the owner's
/// guest freeze, so no destination path crosses into the VM owner.
/// Version 13 fixes suspend to the owner's confined checkpoint location.
/// Version 14 adds host-only credential injection; version 15 carries active-policy bytes.
/// Version 16 adds session-owned terminal state and explicit view focus.
/// Version 17 unifies terminal stream records and the held-console bridge on
/// named MessagePack; old console payloads must never reach a new peer.
/// Version 18 removes whole-server-set MCP refresh from the service-to-owner IPC.
pub const PROTOCOL_VERSION: u16 = 18;

/// Guest loopback port of the agent's DNS proxy (port 53 is redirected here).
pub const GUEST_DNS_PROXY_PORT: u16 = 1053;
/// Guest loopback port of the agent's plain HTTP interception listener.
pub const GUEST_HTTP_PROXY_PORT: u16 = 10080;
/// Guest loopback port of the agent's TLS interception listener.
pub const GUEST_HTTPS_PROXY_PORT: u16 = 10443;

/// Guest loopback ports Capsem's own services own. A VM-namespace publication
/// to one of them would hand the host a path into the guest's DNS or
/// interception proxy, so the host refuses to publish it and the guest refuses
/// to connect it.
pub const CAPSEM_GUEST_LOOPBACK_PORTS: [u16; 4] =
    [53, GUEST_DNS_PROXY_PORT, GUEST_HTTP_PROXY_PORT, GUEST_HTTPS_PROXY_PORT];

/// The guest network namespace a publication's connections reach. There is
/// no fallback between the two: a missing container never becomes the VM.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PublicationTarget {
    /// Loopback inside the running container workload's namespace.
    #[default]
    Container,
    /// Loopback in the VM's own namespace, minus Capsem's service ports.
    Vm,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PublicationAccess {
    #[default]
    LoopbackTcp,
    HttpPreview,
}

/// The cookie a browser preview carries, named once for the gateway that sets
/// it and the confined router that strips it before the workload sees it.
pub const PREVIEW_COOKIE: &str = "capsem_preview";
/// Browser WebSocket credential for embedded surfaces, removed by the
/// confined router before the request reaches the workload.
pub const PREVIEW_WS_PROTOCOL_PREFIX: &str = "capsem-preview.";
/// How long a single-use browser bootstrap token may be exchanged.
pub const PREVIEW_BOOTSTRAP_LIFETIME_SECS: u16 = 30;
/// How long an exchanged preview session admits connections.
pub const PREVIEW_SESSION_LIFETIME_SECS: u16 = 15 * 60;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PreviewAdmissionKind {
    Request,
    WebsocketUpgrade,
}

impl PublicationTarget {
    /// Whether a connection to guest `port` in this namespace is allowed.
    pub fn admits(self, port: u16) -> bool {
        port != 0 && (self == Self::Container || !CAPSEM_GUEST_LOOPBACK_PORTS.contains(&port))
    }
}

/// FNV-1a 64 hash of normalized protocol declarations (lib.rs + ipc.rs +
/// handshake.rs + router.rs + exec_stream.rs). Formatting, documentation and
/// function bodies do not change it; wire-relevant Rust and serde tokens do.
/// Computed by `build.rs`.
pub const SCHEMA_HASH: u64 = include!(concat!(env!("OUT_DIR"), "/schema_hash.txt"));

/// Maximum cumulative file bytes allowed during boot handshake (10MB).
pub const MAX_BOOT_FILE_BYTES: usize = 10_485_760;

/// Grace period (seconds) the guest agent gives its terminal shell to exit
/// after SIGHUP before SIGKILL during shutdown. The agent reports
/// `GuestToHost::ShutdownComplete` as soon as the shell is gone, so this is
/// a ceiling, not the usual cost. capsem-sysutil derives its countdown from
/// this (SHUTDOWN_GRACE_SECS + 1).
pub const SHUTDOWN_GRACE_SECS: u64 = 2;
/// How long the host waits for a guest that has nothing left to save, or that
/// no longer answers. One second past the guest's grace covers the round trip.
pub const SHUTDOWN_SILENT_SECS: u64 = SHUTDOWN_GRACE_SECS + 1;
/// How long the host waits for `GuestToHost::ShutdownComplete` from a sandbox
/// whose files are kept. The guest reports only after its final `sync()`, which
/// takes as long as the disk needs for everything still in memory: stopping the
/// VM earlier loses that data. The usual stop reports within milliseconds.
pub const SHUTDOWN_COMPLETE_TIMEOUT_SECS: u64 = 50;

/// Maximum length of an env var key.
pub const MAX_ENV_KEY_LEN: usize = 256;

/// Maximum length of an env var value (128KB).
pub const MAX_ENV_VALUE_LEN: usize = 131_072;

/// Env var names that are blocked during boot injection.
///
/// These are dangerous because they can hijack the dynamic linker, alter
/// shell behavior, or enable code injection before any user process runs.
/// Case-sensitive (Linux env vars are case-sensitive).
pub const BLOCKED_ENV_VARS: &[&str] = &[
    // Dynamic linker injection
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "LD_BIND_NOT",
    "LD_DEBUG",
    "LD_DYNAMIC_WEAK",
    "LD_PROFILE",
    "LD_SHOW_AUXV",
    "LD_USE_LOAD_BIAS",
    // Shell behavior hijacking
    "IFS",
    "BASH_ENV",
    "ENV",
    "CDPATH",
    "GLOBIGNORE",
    "SHELLOPTS",
    "BASHOPTS",
    "PROMPT_COMMAND",
    "PS4",
];

// Vsock port constants (shared between host and guest)

/// vsock port for structured control messages (resize, heartbeat, exec, file I/O).
pub const VSOCK_PORT_CONTROL: u32 = 5000;
/// vsock port for raw PTY byte streaming (stdin/stdout).
pub const VSOCK_PORT_TERMINAL: u32 = 5001;
/// vsock port for SNI proxy (HTTPS/HTTP traffic from guest).
pub const VSOCK_PORT_SNI_PROXY: u32 = 5002;
/// vsock port for guest lifecycle commands (shutdown/suspend from capsem-sysutil).
pub const VSOCK_PORT_LIFECYCLE: u32 = 5004;
/// vsock port for exec output (direct child process stdout from guest).
pub const VSOCK_PORT_EXEC: u32 = 5005;
/// vsock port for kernel audit stream (execve events from auditd via guest agent).
pub const VSOCK_PORT_AUDIT: u32 = 5006;
/// vsock port for the guest-to-host, length-framed DNS proxy.
pub const VSOCK_PORT_DNS_PROXY: u32 = 5007;
include!(concat!(env!("OUT_DIR"), "/runtime_limits.rs"));
/// Per-session DNS bound. Two sessions cover the A+AAAA burst from every
/// supported concurrent client without shedding either address family.
pub const DNS_SESSION_MAX_IN_FLIGHT: usize = NETWORK_CLIENT_CAPACITY;
/// Guest-initiated data connections for explicitly published container TCP ports.
pub const VSOCK_PORT_PUBLICATION: u32 = 5008;
/// Network cables: each guest `capsem-tun` pumps one cable's ethernet frames
/// over its own connection, opened with the cable id
/// (`privatelink::cable_header`), and the VM owner hands it to that network's
/// switch.
pub const VSOCK_PORT_NETWORK: u32 = 5009;

/// Host-side VSOCK services that the guest is allowed to connect to.
///
/// This is the authoritative raw VSOCK boundary. Guest TCP traffic, model
/// traffic, MCP JSON-RPC, DNS, and process/file audit all enter audited typed
/// service rails through these ports. New raw VSOCK listeners must be added
/// here first so boot, dispatch, tests, and debug output stay in lock-step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostVsockService {
    Control,
    Terminal,
    SniProxy,
    Lifecycle,
    Exec,
    Audit,
    DnsProxy,
    Publication,
    Network,
}

impl HostVsockService {
    pub const fn port(self) -> u32 {
        match self {
            Self::Control => VSOCK_PORT_CONTROL,
            Self::Terminal => VSOCK_PORT_TERMINAL,
            Self::SniProxy => VSOCK_PORT_SNI_PROXY,
            Self::Lifecycle => VSOCK_PORT_LIFECYCLE,
            Self::Exec => VSOCK_PORT_EXEC,
            Self::Audit => VSOCK_PORT_AUDIT,
            Self::DnsProxy => VSOCK_PORT_DNS_PROXY,
            Self::Publication => VSOCK_PORT_PUBLICATION,
            Self::Network => VSOCK_PORT_NETWORK,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Terminal => "terminal",
            Self::SniProxy => "sni_proxy",
            Self::Lifecycle => "lifecycle",
            Self::Exec => "exec",
            Self::Audit => "audit",
            Self::DnsProxy => "dns_proxy",
            Self::Publication => "publication",
            Self::Network => "network",
        }
    }

    pub const fn from_port(port: u32) -> Option<Self> {
        match port {
            VSOCK_PORT_CONTROL => Some(Self::Control),
            VSOCK_PORT_TERMINAL => Some(Self::Terminal),
            VSOCK_PORT_SNI_PROXY => Some(Self::SniProxy),
            VSOCK_PORT_LIFECYCLE => Some(Self::Lifecycle),
            VSOCK_PORT_EXEC => Some(Self::Exec),
            VSOCK_PORT_AUDIT => Some(Self::Audit),
            VSOCK_PORT_DNS_PROXY => Some(Self::DnsProxy),
            VSOCK_PORT_PUBLICATION => Some(Self::Publication),
            VSOCK_PORT_NETWORK => Some(Self::Network),
            _ => None,
        }
    }
}

pub const HOST_VSOCK_SERVICES: &[HostVsockService] = &[
    HostVsockService::Control,
    HostVsockService::Terminal,
    HostVsockService::SniProxy,
    HostVsockService::Lifecycle,
    HostVsockService::Exec,
    HostVsockService::Audit,
    HostVsockService::DnsProxy,
    HostVsockService::Publication,
    HostVsockService::Network,
];

pub const HOST_VSOCK_PORTS: &[u32] = &[
    VSOCK_PORT_CONTROL,
    VSOCK_PORT_TERMINAL,
    VSOCK_PORT_SNI_PROXY,
    VSOCK_PORT_LIFECYCLE,
    VSOCK_PORT_EXEC,
    VSOCK_PORT_AUDIT,
    VSOCK_PORT_DNS_PROXY,
    VSOCK_PORT_PUBLICATION,
    VSOCK_PORT_NETWORK,
];

pub const fn host_vsock_services() -> &'static [HostVsockService] {
    HOST_VSOCK_SERVICES
}

pub const fn host_vsock_ports() -> &'static [u32] {
    HOST_VSOCK_PORTS
}

// ---------------------------------------------------------------------------
// Framed MCP transport (MITM MCP unification T0 wire gate)
// ---------------------------------------------------------------------------

/// Magic marker for framed MCP-over-vsock payloads on the MITM port.
pub const MCP_FRAME_MAGIC: u16 = 0x4d43; // "MC"
/// Version for the framed MCP transport envelope.
pub const MCP_FRAME_VERSION: u8 = 1;
/// Fixed header length after the `u32 total_frame_len_be` prefix.
pub const MCP_FRAME_HEADER_LEN: u8 = 16;
/// Notifications reserve `stream_id=0` and set this flag.
pub const MCP_FRAME_FLAG_NOTIFICATION: u16 = 0x0001;
/// Maximum encoded correlation token, including JSON string delimiters.
pub const MCP_JSON_RPC_ID_MAX_BYTES: usize = {
    let string = MCP_REQUEST_ID_MAX_BYTES * 6 + 2;
    if string > 20 {
        string
    } else {
        20
    }
};
/// Physical JSON-RPC allowance: usable content plus a separately bounded ID
/// field. IDs can be remapped between peers without shrinking usable content.
pub const MCP_JSON_RPC_MAX_BYTES: usize = MCP_PAYLOAD_MAX_BYTES + MCP_JSON_RPC_ID_MAX_BYTES + b",\"id\":".len();
/// Maximum frame body after the length prefix, including fixed protocol
/// fields and maximum attribution. The usable JSON-RPC limit is independent
/// of how much attribution any particular frame carries.
pub const MCP_FRAME_MAX_SIZE: usize =
    MCP_JSON_RPC_MAX_BYTES + MCP_FRAME_HEADER_LEN as usize + MCP_FRAME_MAX_PROCESS_NAME_LEN;
/// The guest's end of an MCP session, in band: a length no frame can have.
/// A vsock shutdown can reach the host ahead of bytes still in flight on
/// Apple VZ, so the relay never uses one to say it is done.
pub const MCP_SESSION_END: [u8; 4] = [0; 4];
/// Maximum per-frame process attribution length.
pub const MCP_FRAME_MAX_PROCESS_NAME_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpFrame {
    pub stream_id: u32,
    pub flags: u16,
    pub process_name: String,
    pub payload: Vec<u8>,
}

impl McpFrame {
    pub fn is_notification(&self) -> bool {
        self.stream_id == 0 && self.flags & MCP_FRAME_FLAG_NOTIFICATION != 0
    }
}

/// Encode a framed MCP payload as:
/// `[u32 total_len_be][fixed header][process_name bytes][payload bytes]`.
pub fn encode_mcp_frame(stream_id: u32, flags: u16, process_name: &str, payload: &[u8]) -> Result<Vec<u8>> {
    let header = encode_mcp_frame_header(stream_id, flags, process_name, payload.len())?;
    let mut out = Vec::with_capacity(header.as_bytes().len() + payload.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Fixed storage for the prefix, protocol fields and bounded attribution only.
/// Writers can borrow their already encoded payload instead of copying it.
#[derive(Debug)]
pub struct McpFrameHeader {
    bytes: [u8; 4 + MCP_FRAME_HEADER_LEN as usize + MCP_FRAME_MAX_PROCESS_NAME_LEN],
    len: usize,
}
impl McpFrameHeader {
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// Validate the complete envelope before any transport write or payload allocation.
pub fn encode_mcp_frame_header(
    stream_id: u32,
    flags: u16,
    process_name: &str,
    payload_len: usize,
) -> Result<McpFrameHeader> {
    validate_mcp_frame_stream_flags(stream_id, flags)?;
    if payload_len > MCP_JSON_RPC_MAX_BYTES {
        bail!("MCP payload too large: {payload_len} bytes (max {MCP_JSON_RPC_MAX_BYTES})");
    }

    let process_name_bytes = process_name.as_bytes();
    if process_name_bytes.len() > MCP_FRAME_MAX_PROCESS_NAME_LEN {
        bail!("MCP process name too long: {} bytes", process_name_bytes.len());
    }

    let total_len = (MCP_FRAME_HEADER_LEN as usize)
        .checked_add(process_name_bytes.len())
        .and_then(|prefix| prefix.checked_add(payload_len))
        .context("MCP frame length overflow")?;
    if total_len > MCP_FRAME_MAX_SIZE {
        bail!("MCP frame too large: {total_len} bytes");
    }

    let process_name_len: u16 = process_name_bytes
        .len()
        .try_into()
        .context("MCP process name length overflow")?;
    let payload_len: u32 = payload_len.try_into().context("MCP payload length overflow")?;
    let total_len_u32: u32 = total_len.try_into().context("MCP frame length overflow")?;

    let mut out = McpFrameHeader {
        bytes: [0; 4 + MCP_FRAME_HEADER_LEN as usize + MCP_FRAME_MAX_PROCESS_NAME_LEN],
        len: 4 + MCP_FRAME_HEADER_LEN as usize + process_name_bytes.len(),
    };
    out.bytes[..4].copy_from_slice(&total_len_u32.to_be_bytes());
    out.bytes[4..6].copy_from_slice(&MCP_FRAME_MAGIC.to_be_bytes());
    out.bytes[6] = MCP_FRAME_VERSION;
    out.bytes[7] = MCP_FRAME_HEADER_LEN;
    out.bytes[8..12].copy_from_slice(&stream_id.to_be_bytes());
    out.bytes[12..14].copy_from_slice(&flags.to_be_bytes());
    out.bytes[14..16].copy_from_slice(&process_name_len.to_be_bytes());
    out.bytes[16..20].copy_from_slice(&payload_len.to_be_bytes());
    out.bytes[4 + MCP_FRAME_HEADER_LEN as usize..out.len].copy_from_slice(process_name_bytes);
    Ok(out)
}

fn validate_mcp_frame_stream_flags(stream_id: u32, flags: u16) -> Result<()> {
    let reserved_flags = flags & !MCP_FRAME_FLAG_NOTIFICATION;
    if reserved_flags != 0 {
        bail!("reserved MCP frame flags set: 0x{reserved_flags:04x}");
    }

    let notification = flags & MCP_FRAME_FLAG_NOTIFICATION != 0;
    match (stream_id, notification) {
        (0, true) => Ok(()),
        (0, false) => bail!("MCP stream id 0 is reserved for notifications"),
        (_, true) => bail!("MCP notification flag requires stream id 0"),
        (_, false) => Ok(()),
    }
}

/// Quick classifier used by the MITM first-byte sniff after process metadata
/// has been stripped.
pub fn looks_like_mcp_frame_prefix(buf: &[u8]) -> bool {
    if buf.len() < 6 {
        return false;
    }
    let total_len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if !(MCP_FRAME_HEADER_LEN as usize..=MCP_FRAME_MAX_SIZE).contains(&total_len) {
        return false;
    }
    u16::from_be_bytes([buf[4], buf[5]]) == MCP_FRAME_MAGIC
}

/// Decode the frame body after the four-byte total length prefix.
pub fn decode_mcp_frame_body(body: &[u8]) -> Result<McpFrame> {
    if body.len() < MCP_FRAME_HEADER_LEN as usize {
        bail!("MCP frame body too short: {} bytes", body.len());
    }
    if body.len() > MCP_FRAME_MAX_SIZE {
        bail!("MCP frame body too large: {} bytes", body.len());
    }

    let magic = u16::from_be_bytes([body[0], body[1]]);
    if magic != MCP_FRAME_MAGIC {
        bail!("invalid MCP frame magic: 0x{magic:04x}");
    }
    let version = body[2];
    if version != MCP_FRAME_VERSION {
        bail!("unsupported MCP frame version: {version}");
    }
    let header_len = body[3];
    if header_len != MCP_FRAME_HEADER_LEN {
        bail!("invalid MCP frame header length: {header_len}");
    }

    let stream_id = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
    let flags = u16::from_be_bytes([body[8], body[9]]);
    validate_mcp_frame_stream_flags(stream_id, flags)?;

    let process_name_len = u16::from_be_bytes([body[10], body[11]]) as usize;
    let payload_len = u32::from_be_bytes([body[12], body[13], body[14], body[15]]) as usize;
    if payload_len > MCP_JSON_RPC_MAX_BYTES {
        bail!("MCP payload too large: {payload_len} bytes (max {MCP_JSON_RPC_MAX_BYTES})");
    }
    if process_name_len > MCP_FRAME_MAX_PROCESS_NAME_LEN {
        bail!("MCP process name too long: {process_name_len} bytes");
    }

    let expected = MCP_FRAME_HEADER_LEN as usize + process_name_len + payload_len;
    if body.len() != expected {
        bail!("invalid MCP frame length: body={} expected={expected}", body.len());
    }

    let process_start = MCP_FRAME_HEADER_LEN as usize;
    let payload_start = process_start + process_name_len;
    let process_name = std::str::from_utf8(&body[process_start..payload_start])
        .context("MCP process name is not UTF-8")?
        .to_string();
    let payload = body[payload_start..].to_vec();

    Ok(McpFrame {
        stream_id,
        flags,
        process_name,
        payload,
    })
}

// ---------------------------------------------------------------------------
// Message types
// ---------------------------------------------------------------------------

/// Commands sent from host to guest over vsock:5000.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "t", content = "d", rename_all = "lowercase")]
pub enum HostToGuest {
    // -- Boot --
    /// Clock sync at boot (first message after Ready).
    /// `traceparent` is the W3C Trace Context header for this VM's
    /// boot operation (W5). The guest agent reads it on receipt and
    /// stamps every subsequent log line with the trace_id, so a
    /// failure during boot (kernel panic, init script error) appears
    /// in the unified timeline alongside the host-side spans.
    /// Empty string means "no trace context" (legacy hosts).
    BootConfig {
        epoch_secs: u64,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        traceparent: String,
    },
    /// Set a single environment variable in the guest.
    SetEnv { key: String, value: String },
    /// Signals that all boot-time env vars and files have been sent.
    BootConfigDone,
    // -- Terminal --
    /// Request terminal resize.
    Resize { cols: u16, rows: u16 },
    /// Execute command in guest PTY.
    Exec { id: u64, command: String },
    /// Stop an in-flight exec and its process group. Idempotent so replaying a
    /// cancellation after a control-channel rekey cannot affect another job.
    CancelExec { id: u64, cancellation_id: u64 },
    // -- Heartbeat --
    /// Liveness check + clock resync (handles Mac sleep drift).
    Ping { epoch_secs: u64 },
    // -- Reliability --
    /// Receipt confirmation for an ackable `GuestToHost` response
    /// (ExecDone, FileOpDone, FileContent, Error). Symmetric counterpart
    /// to `GuestToHost::Ack`: the host bridge emits this immediately on
    /// receipt of an ackable guest response; the agent holds every
    /// outbound ackable response in a pending map keyed by `id` and
    /// re-sends on every fresh control conn until the matching
    /// `AckReply` arrives. Closes the bidirectional silent-drop hole
    /// on the guest->host return path (Apple VZ post-restoreState
    /// pattern: write returns success, bytes never propagate).
    AckReply { id: u64 },
    // -- File operations (reserved) --
    /// Inject file into guest workspace.
    FileWrite {
        id: u64,
        path: String,
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
        mode: u32,
    },
    /// Request file content from guest.
    FileRead { id: u64, path: String },
    /// Delete file in guest workspace.
    FileDelete { id: u64, path: String },
    // -- Lifecycle --
    /// Graceful shutdown request.
    Shutdown,
    /// Correlated filesystem barrier. Freeze syncs before stopping writes;
    /// thaw must report completion before a rejected suspend is recoverable.
    SnapshotTransition { id: u64, frozen: bool },
    /// Connect to loopback `port` in the `target` namespace. Absent on older
    /// hosts, where every publication was the container's.
    ConnectPort {
        flow: router::FlowKey,
        port: u16,
        #[serde(default, skip_serializing_if = "crate::sparse::is_default")]
        target: PublicationTarget,
    },
    /// Cancel a bounded set of flows from this control connection's VM boot.
    AbortPorts { flows: Vec<router::FlowKey> },
    /// Receipt of a terminal flow report; distinct from exec/file job IDs.
    PortCloseAck { flow: router::FlowKey },
    /// Bring up (or keep up) the tap for one network cable with this address
    /// and prefix, and keep its pump connected under the cable's id.
    PlugCable {
        cable: u32,
        address: std::net::Ipv4Addr,
        prefix: u8,
    },
    /// Stop the cable's pump; its tap goes with it.
    UnplugCable { cable: u32 },
}

/// A single boot timing measurement from the guest init script.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BootStage {
    pub name: String,
    pub duration_ms: u64,
}

/// A kernel audit record streamed from guest to host over vsock:5006.
///
/// Each record represents a single `execve` syscall captured by the kernel
/// audit subsystem. The guest agent tails auditd output, correlates multi-line
/// records by audit ID, and serializes them as MessagePack frames.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuditRecord {
    /// Microseconds since epoch (from kernel audit timestamp).
    pub timestamp_us: u64,
    /// Guest PID that called execve.
    pub pid: u32,
    /// Parent PID.
    pub ppid: u32,
    /// User ID.
    pub uid: u32,
    /// Executable path (e.g. "/usr/bin/python3").
    pub exe: String,
    /// Short command name (e.g. "python3").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comm: Option<String>,
    /// Full command line (reconstructed from EXECVE record argv).
    pub argv: String,
    /// Working directory at exec time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// TTY name (e.g. "pts/0") or None for background processes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tty: Option<String>,
    /// Kernel session ID (tty grouping).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<u32>,
    /// Parent executable path (quick "bash spawned python" queries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_exe: Option<String>,
    /// Kernel audit event ID (for deduplication and tracing).
    pub audit_id: String,
}

/// Encode an `AuditRecord` into a length-prefixed RMP frame.
pub fn encode_audit_record(record: &AuditRecord) -> Result<Vec<u8>> {
    let payload = rmp_serde::to_vec_named(record).context("failed to encode AuditRecord")?;
    let len = payload.len() as u32;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Decode an `AuditRecord` from an RMP payload (without the length prefix).
pub fn decode_audit_record(payload: &[u8]) -> Result<AuditRecord> {
    framing::decode_from_guest(payload).context("failed to decode AuditRecord")
}

pub use dns_session::{DnsRequest, DnsResponse};

/// Encode a `DnsRequest` into a length-prefixed RMP frame.
pub fn encode_dns_request(req: &DnsRequest) -> Result<Vec<u8>> {
    if req.id == 0 {
        bail!("DNS query ID must be nonzero");
    }
    framing::encode_frame(&dns_session::DnsSessionMessage::Query(req), MAX_FRAME_SIZE)
        .context("failed to encode DnsRequest")
}

/// Decode a `DnsRequest` from an RMP payload (without the length prefix).
pub fn decode_dns_request(payload: &[u8]) -> Result<DnsRequest> {
    match dns_session::decode_dns_session_message(payload)? {
        dns_session::DnsSessionMessage::Query(request) => Ok(request),
        dns_session::DnsSessionMessage::Cancel(_) => bail!("DNS cancellation is not a query"),
    }
}

pub fn decode_dns_session_message(payload: &[u8]) -> Result<dns_session::DnsSessionMessage> {
    framing::decode_from_guest(payload).context("failed to decode DNS session message")
}

pub fn encode_dns_cancellation(cancel: &dns_session::DnsQueryCancellation) -> Result<Vec<u8>> {
    let message = dns_session::DnsSessionMessage::<&DnsRequest>::Cancel(*cancel);
    framing::encode_frame(&message, MAX_FRAME_SIZE).context("failed to encode DNS cancellation")
}

/// Encode a `DnsResponse` into a length-prefixed RMP frame.
pub fn encode_dns_response(resp: &DnsResponse) -> Result<Vec<u8>> {
    if resp.id == 0 {
        bail!("DNS response ID must be nonzero");
    }
    framing::encode_frame(&dns_session::DnsSessionReply::Answer(resp), MAX_FRAME_SIZE)
        .context("failed to encode DnsResponse")
}

/// Decode a `DnsResponse` from an RMP payload (without the length prefix).
pub fn decode_dns_response(payload: &[u8]) -> Result<DnsResponse> {
    match decode_dns_session_reply(payload)? {
        dns_session::DnsSessionReply::Answer(response) => Ok(response),
        dns_session::DnsSessionReply::Pending { .. } => bail!("DNS pending receipt is not an answer"),
    }
}

pub fn encode_dns_pending(id: std::num::NonZeroU32, registration: &approval::ApprovalRegistration) -> Result<Vec<u8>> {
    registration.validate().map_err(anyhow::Error::msg)?;
    let message = dns_session::DnsSessionReply::<&DnsResponse>::Pending {
        id,
        registration: registration.clone(),
    };
    framing::encode_frame(&message, MAX_FRAME_SIZE).context("failed to encode DNS pending receipt")
}

pub fn decode_dns_session_reply(payload: &[u8]) -> Result<dns_session::DnsSessionReply> {
    let message: dns_session::DnsSessionReply = rmp_serde::from_slice(payload).context("failed to decode DNS reply")?;
    if let dns_session::DnsSessionReply::Pending { registration, .. } = &message {
        registration.validate().map_err(anyhow::Error::msg)?;
    }
    Ok(message)
}

/// Messages sent from guest to host over vsock:5000.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "t", content = "d", rename_all = "lowercase")]
pub enum GuestToHost {
    /// Request browser navigation on the attached client's machine, never
    /// arbitrary host commands. The owner validates it before publication.
    OpenUrl { url: browser::BrowserUrl },
    CredentialLogin {
        submission: credential_login::CredentialLoginSubmission,
    },
    // -- Boot --
    /// Agent alive, waiting for boot config.
    Ready { version: String },
    /// Boot config applied, terminal ready.
    BootReady,
    /// Boot timing measurements from the guest init script.
    BootTiming { stages: Vec<BootStage> },
    // -- Terminal --
    /// Exec started: handshake on the dedicated exec connection. The default
    /// keeps immutable pre-streaming guest images compatible.
    ExecStarted {
        id: u64,
        #[serde(default, skip_serializing_if = "crate::sparse::is_default")]
        output_protocol: ExecOutputProtocol,
    },
    /// Command completed with exit code.
    ExecDone { id: u64, exit_code: i32 },
    // -- Heartbeat --
    /// Heartbeat response.
    Pong,
    // -- Reliability --
    /// Receipt confirmation for an ackable `HostToGuest` (Exec, FileWrite,
    /// FileRead, FileDelete). Sent by the agent immediately on read of
    /// such a message, *before* processing it. The host bridge holds
    /// every outbound ackable message in a pending map keyed by `id` and
    /// re-sends on the next fresh control conn until the matching `Ack`
    /// arrives -- this is the protocol-level cover for Apple VZ's
    /// post-restoreState silent-drop pattern (write returns success, the
    /// bytes never propagate, the original watchdog could only guess
    /// from a timer). Agent dedup ensures a re-sent message that
    /// actually did land twice doesn't double-execute.
    Ack { id: u64 },
    // -- File telemetry (reserved) --
    /// Telemetry: file created in guest.
    FileCreated { path: String, size: u64 },
    /// Telemetry: file modified in guest.
    FileModified { path: String, size: u64 },
    /// Telemetry: file deleted in guest.
    FileDeleted { path: String },
    /// Response to FileRead.
    FileContent {
        id: u64,
        path: String,
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
    /// Acknowledgment of a successful FileWrite or FileDelete.
    FileOpDone { id: u64 },
    /// Error encountered during a file operation or exec.
    Error { id: u64, message: String },
    // -- Lifecycle --
    /// Guest requests shutdown.
    ShutdownRequest,
    /// Guest requests suspend.
    SuspendRequest,
    /// The guest finished its shutdown work: the terminal shell has exited
    /// (or was killed at the end of `SHUTDOWN_GRACE_SECS`) and dirty pages
    /// are synced. The host stops the VM on receipt instead of waiting out a
    /// fixed timer; `SHUTDOWN_COMPLETE_TIMEOUT_SECS` bounds a guest that
    /// never answers.
    ShutdownComplete,
    /// Result of the exact requested filesystem transition, not receipt.
    SnapshotTransitioned {
        id: u64,
        frozen: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Terminal guest endpoint report. Replayed until PortCloseAck.
    PortClosed {
        flow: router::FlowKey,
        report: router::CloseReport,
    },
}

// ---------------------------------------------------------------------------
// Frame-shape detector
// ---------------------------------------------------------------------------

/// Returns true if `data` starts with bytes that look like a `to_vec_named`
/// adjacently-tagged enum frame produced by [`encode_host_msg`] /
/// [`encode_guest_msg`] (the `HostToGuest` / `GuestToHost` envelopes use
/// `#[serde(tag = "t", content = "d")]`).
///
/// Frame shapes:
/// - Unit variants (e.g. `Pong`, `BootConfigDone`):
///   `0x81 0xa1 't' 0xa? <variant_name>` -- fixmap[1].
/// - Variants with payload (e.g. `BootConfig { epoch_secs }`):
///   `0x82 0xa1 't' 0xa? <variant_name> 0xa1 'd' ...` -- fixmap[2].
///
/// Use this from any sink that forwards raw guest output to a tty so a
/// stray IPC frame leaks loudly into telemetry instead of silently into
/// the user's terminal. Targets the start-of-buffer case only;
/// MessagePack bytes appearing in the middle of legitimate file content
/// (e.g. `cat msgpack-blob.bin`) are not a leak.
///
pub fn looks_like_ipc_frame(data: &[u8]) -> bool {
    data.len() >= 4
        && (data[0] == 0x81 || data[0] == 0x82)
        && data[1] == 0xa1
        && data[2] == b't'
        && (0xa0..=0xbf).contains(&data[3])
}

// ---------------------------------------------------------------------------
// Framing: [4-byte BE length][RMP payload]
// ---------------------------------------------------------------------------

/// Encode a `HostToGuest` message into a length-prefixed RMP frame.
pub fn encode_host_msg(msg: &HostToGuest) -> Result<Vec<u8>> {
    framing::encode_frame(msg, MAX_FRAME_SIZE).map_err(|error| {
        anyhow::anyhow!("HostToGuest frame exceeds MAX_FRAME_SIZE ({MAX_FRAME_SIZE}) or cannot encode: {error}")
    })
}

/// Decode a `HostToGuest` message from an RMP payload (without the length prefix).
pub fn decode_host_msg(payload: &[u8]) -> Result<HostToGuest> {
    rmp_serde::from_slice(payload).context("failed to decode HostToGuest")
}

/// Encode a `GuestToHost` message into a length-prefixed RMP frame.
pub fn encode_guest_msg(msg: &GuestToHost) -> Result<Vec<u8>> {
    framing::encode_frame(msg, MAX_FRAME_SIZE).map_err(|error| {
        anyhow::anyhow!("GuestToHost frame exceeds MAX_FRAME_SIZE ({MAX_FRAME_SIZE}) or cannot encode: {error}")
    })
}

/// Decode a `GuestToHost` message from an RMP payload (without the length prefix).
pub fn decode_guest_msg(payload: &[u8]) -> Result<GuestToHost> {
    framing::decode_from_guest(payload).context("failed to decode GuestToHost")
}

/// Return the max allowed control frame size.
pub fn max_frame_size() -> u32 {
    MAX_FRAME_SIZE
}

// ---------------------------------------------------------------------------
// Boot handshake validation
// ---------------------------------------------------------------------------

/// Check if an env var name is blocked (exact match or `LD_` prefix).
pub fn is_blocked_env_var(key: &str) -> bool {
    if BLOCKED_ENV_VARS.contains(&key) {
        return true;
    }
    // Block any LD_ prefixed var not in the explicit list (catch-all for
    // future linker variables like LD_TRACE_LOADED_OBJECTS).
    if key.starts_with("LD_") {
        return true;
    }
    // Block bash function exports (BASH_FUNC_name%%)
    if key.starts_with("BASH_FUNC_") {
        return true;
    }
    false
}

/// Validate an env var key for boot injection.
///
/// Rejects: empty keys, keys containing `=` or NUL bytes, keys exceeding
/// `MAX_ENV_KEY_LEN`, and keys matching the blocklist.
pub fn validate_env_key(key: &str) -> Result<()> {
    if key.is_empty() {
        bail!("env var key is empty");
    }
    if key.contains('=') {
        bail!("env var key contains '=': {key:?}");
    }
    if key.contains('\0') {
        bail!("env var key contains NUL byte: {key:?}");
    }
    if key.len() > MAX_ENV_KEY_LEN {
        bail!(
            "env var key exceeds max length ({} > {MAX_ENV_KEY_LEN}): {key:?}",
            key.len()
        );
    }
    if is_blocked_env_var(key) {
        bail!("env var key is blocked: {key:?}");
    }
    Ok(())
}

/// Validate the variables of a create or run request, which the guest would
/// otherwise drop with only a line in its own log. The error names the variable
/// and never quotes its value.
pub fn validate_request_env(env: &std::collections::HashMap<String, String>) -> Result<()> {
    if env.len() > MAX_REQUEST_ENV_VARS {
        bail!(
            "{} environment variables were given; the limit is {MAX_REQUEST_ENV_VARS}",
            env.len()
        );
    }
    for (key, value) in env {
        validate_env_key(key)?;
        if let Err(error) = validate_env_value(value) {
            bail!("{key}: {error}");
        }
    }
    Ok(())
}

/// Validate an env var value for boot injection.
///
/// Rejects: values containing NUL bytes, values exceeding `MAX_ENV_VALUE_LEN`.
pub fn validate_env_value(value: &str) -> Result<()> {
    if value.contains('\0') {
        bail!("env var value contains NUL byte");
    }
    if value.len() > MAX_ENV_VALUE_LEN {
        bail!(
            "env var value exceeds max length ({} > {MAX_ENV_VALUE_LEN})",
            value.len()
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/hostile_guest.rs"]
mod hostile_guest_tests;
#[cfg(test)]
mod tests;
