//! Protocol types for the MCP aggregator subprocess.
//!
//! The aggregator is a low-privilege subprocess that manages connections to
//! external MCP servers. It communicates with capsem-process over stdin/stdout
//! using length-prefixed MessagePack frames (see `write_frame`/`read_frame`).
//!
//! Separation boundary: the aggregator handles external server connections
//! (rmcp HTTP, bearer tokens). It does NOT have access to the VM, session DB,
//! filesystem, or service IPC.

use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

use crate::mcp_contracts::{McpPromptDef, McpResourceDef, McpServerDef, McpToolDef};

// ── Length-prefixed MessagePack framing ────────────────────────────
//
// Wire format: [4 bytes big-endian payload length] [N bytes msgpack]
// This binary control envelope is larger than the usable external JSON-RPC
// payload: short JSON floating-point values can expand into nine-byte binary
// values, and typed discovery records include routing metadata. Preserve the
// existing 16 MiB allowance for a 1 MiB payload, deriving both from one owner.
pub const MAX_FRAME_SIZE: u32 = (crate::MCP_PAYLOAD_MAX_BYTES * 16) as u32;

/// A frame refused before any bytes are written, so the stream stays aligned.
/// The length is a lower bound: encoding stops at the first excessive write.
#[derive(Debug)]
pub struct AggregatorFrameTooLarge(pub usize);

impl std::fmt::Display for AggregatorFrameTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "frame too large: at least {} bytes (max {MAX_FRAME_SIZE})", self.0)
    }
}

impl std::error::Error for AggregatorFrameTooLarge {}

/// Write a length-prefixed msgpack frame.
pub async fn write_frame<W, T>(writer: &mut W, msg: &T) -> Result<()>
where
    W: AsyncWriteExt + Unpin,
    T: Serialize,
{
    // Reuse the shared final-frame writer: stop traversal/allocation at the
    // transport ceiling, with no sizing pass or payload-to-frame copy.
    let frame = crate::framing::encode_frame(msg, MAX_FRAME_SIZE).map_err(|error| {
        if crate::framing::is_frame_too_large(&error) {
            anyhow::Error::new(AggregatorFrameTooLarge(MAX_FRAME_SIZE as usize + 1))
        } else {
            anyhow::Error::new(error).context("msgpack serialize")
        }
    })?;
    writer.write_all(&frame).await.context("write frame")?;
    writer.flush().await.context("flush frame")?;
    Ok(())
}

/// Read a length-prefixed msgpack frame. Returns None on EOF.
pub async fn read_frame<R, T>(reader: &mut R) -> Result<Option<T>>
where
    R: AsyncReadExt + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e).context("read frame length"),
    }
    let len = u32::from_be_bytes(len_buf);
    if len > MAX_FRAME_SIZE {
        anyhow::bail!("frame too large: {len} bytes (max {MAX_FRAME_SIZE})");
    }
    let mut buf = vec![0u8; len as usize];
    reader.read_exact(&mut buf).await.context("read frame payload")?;
    let msg: T = rmp_serde::from_slice(&buf).context("msgpack deserialize")?;
    Ok(Some(msg))
}

// ── Request (process -> aggregator) ─────────────────────────────────

/// A request from capsem-process to the aggregator subprocess.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregatorRequest {
    /// Correlation ID for matching responses to requests.
    pub id: u64,
    #[serde(flatten)]
    pub method: AggregatorMethod,
}

/// The set of operations the aggregator supports.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum AggregatorMethod {
    /// List all server definitions with connection status.
    #[serde(rename = "list_servers")]
    ListServers,

    /// List all discovered tools across connected servers.
    #[serde(rename = "list_tools")]
    ListTools,

    /// List all discovered resources across connected servers.
    #[serde(rename = "list_resources")]
    ListResources,

    /// List all discovered prompts across connected servers.
    #[serde(rename = "list_prompts")]
    ListPrompts,

    /// Call a tool on an external MCP server.
    #[serde(rename = "call_tool")]
    CallTool {
        /// Namespaced tool name (e.g. "github__search_repos").
        name: String,
        /// Tool arguments as a JSON object.
        arguments: serde_json::Value,
        /// How long the aggregator may wait on the upstream server before it
        /// cancels the request there and answers with an error. Without it a
        /// server that never answered left one aggregator task and one
        /// pending rmcp request behind for every call the endpoint gave up on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },

    /// Read a resource from an external MCP server.
    #[serde(rename = "read_resource")]
    ReadResource {
        /// Namespaced resource URI.
        uri: String,
        /// See `CallTool::timeout_ms`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },

    /// Get a prompt from an external MCP server.
    #[serde(rename = "get_prompt")]
    GetPrompt {
        /// Namespaced prompt name.
        name: String,
        /// Prompt arguments as a JSON object.
        arguments: serde_json::Value,
        /// See `CallTool::timeout_ms`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u64>,
    },

    /// Disconnect from all servers, reload definitions, and reconnect.
    #[serde(rename = "refresh")]
    Refresh {
        /// New server definitions to use (replaces the current set).
        servers: Vec<McpServerDef>,
    },
    /// Refresh discovery of one enabled server from the applied definition set.
    #[serde(rename = "refresh_server")]
    RefreshServer { server_id: String },
    /// Update only availability of the existing boot slots.
    #[serde(rename = "sandbox_enabled")]
    SandboxEnabled { enabled: Vec<bool> },

    /// Shut down all connections and exit.
    #[serde(rename = "shutdown")]
    Shutdown,
}

// ── Response (aggregator -> process) ────────────────────────────────

/// A response from the aggregator subprocess.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregatorResponse {
    /// Correlation ID matching the request.
    pub id: u64,
    #[serde(flatten)]
    pub body: AggregatorResult,
}

/// The result of an aggregator operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AggregatorResult {
    Error {
        error: String,
    },
    Servers {
        servers: Vec<AggregatorServerStatus>,
    },
    Tools {
        tools: Vec<McpToolDef>,
    },
    Resources {
        resources: Vec<McpResourceDef>,
    },
    Prompts {
        prompts: Vec<McpPromptDef>,
    },
    ServerRefresh {
        outcome: McpServerRefreshOutcome,
    },
    /// Result of a tool call, resource read, or prompt get.
    CallResult {
        result: serde_json::Value,
    },
    /// Acknowledgement (refresh, shutdown).
    Ok {
        ok: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpServerRefreshOutcome {
    Refreshed,
    NotConfigured,
    Disabled,
    Failed,
}

/// Status of a single MCP server as reported by the aggregator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregatorServerStatus {
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub source: String,
    /// True if this server uses stdio transport (subprocess).
    #[serde(default, skip_serializing_if = "crate::sparse::is_default")]
    pub is_stdio: bool,
    pub connected: bool,
    pub tool_count: usize,
    pub resource_count: usize,
    pub prompt_count: usize,
}

// ── Client (used by capsem-process and MITM MCP endpoint) ───────────

/// Internal message sent through the client's mpsc channel.
pub type ClientMessage = (AggregatorRequest, oneshot::Sender<AggregatorResponse>);

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

/// Client handle for communicating with the aggregator subprocess.
///
/// Multiple callers share one `AggregatorClient` via `Arc`. Each call
/// sends a request through an mpsc channel to a background driver task, which
/// serializes requests to the subprocess stdin and routes responses back.
#[derive(Clone)]
pub struct AggregatorClient {
    tx: mpsc::Sender<ClientMessage>,
}

impl AggregatorClient {
    /// Create a new client backed by the given channel.
    ///
    /// The caller must spawn a driver task that reads from `rx` and forwards
    /// requests to the subprocess (see `capsem-process` for the driver).
    pub fn new(tx: mpsc::Sender<ClientMessage>) -> Self {
        Self { tx }
    }

    /// Create a client/receiver pair for wiring up the driver.
    pub fn channel(buffer: usize) -> (Self, mpsc::Receiver<ClientMessage>) {
        let (tx, rx) = mpsc::channel(buffer);
        (Self { tx }, rx)
    }

    /// Send a request and wait for the response.
    pub async fn request(&self, method: AggregatorMethod) -> Result<AggregatorResult> {
        let id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
        let req = AggregatorRequest { id, method };
        let (resp_tx, resp_rx) = oneshot::channel();

        self.tx
            .send((req, resp_tx))
            .await
            .map_err(|_| anyhow::anyhow!("aggregator channel closed"))?;

        let resp = resp_rx.await.context("aggregator response channel dropped")?;

        Ok(resp.body)
    }

    /// List servers with connection status.
    pub async fn list_servers(&self) -> Result<Vec<AggregatorServerStatus>> {
        match self.request(AggregatorMethod::ListServers).await? {
            AggregatorResult::Servers { servers } => Ok(servers),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {:?}", other)),
        }
    }

    /// List all discovered tools.
    pub async fn list_tools(&self) -> Result<Vec<McpToolDef>> {
        match self.request(AggregatorMethod::ListTools).await? {
            AggregatorResult::Tools { tools } => Ok(tools),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {:?}", other)),
        }
    }

    /// List all discovered resources.
    pub async fn list_resources(&self) -> Result<Vec<McpResourceDef>> {
        match self.request(AggregatorMethod::ListResources).await? {
            AggregatorResult::Resources { resources } => Ok(resources),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {:?}", other)),
        }
    }

    /// List all discovered prompts.
    pub async fn list_prompts(&self) -> Result<Vec<McpPromptDef>> {
        match self.request(AggregatorMethod::ListPrompts).await? {
            AggregatorResult::Prompts { prompts } => Ok(prompts),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {:?}", other)),
        }
    }

    /// Call a tool on an external MCP server. `timeout` bounds the upstream
    /// wait inside the aggregator, which cancels the request there when it
    /// elapses.
    pub async fn call_tool(
        &self,
        namespaced_name: &str,
        arguments: serde_json::Value,
        timeout: Option<std::time::Duration>,
    ) -> Result<serde_json::Value> {
        match self
            .request(AggregatorMethod::CallTool {
                name: namespaced_name.to_string(),
                arguments,
                timeout_ms: timeout.map(|t| t.as_millis() as u64),
            })
            .await?
        {
            AggregatorResult::CallResult { result } => Ok(result),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {:?}", other)),
        }
    }

    /// Read a resource from an external MCP server. See `call_tool` for `timeout`.
    pub async fn read_resource(
        &self,
        namespaced_uri: &str,
        timeout: Option<std::time::Duration>,
    ) -> Result<serde_json::Value> {
        match self
            .request(AggregatorMethod::ReadResource {
                uri: namespaced_uri.to_string(),
                timeout_ms: timeout.map(|t| t.as_millis() as u64),
            })
            .await?
        {
            AggregatorResult::CallResult { result } => Ok(result),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {:?}", other)),
        }
    }

    /// Get a prompt from an external MCP server. See `call_tool` for `timeout`.
    pub async fn get_prompt(
        &self,
        namespaced_name: &str,
        arguments: serde_json::Value,
        timeout: Option<std::time::Duration>,
    ) -> Result<serde_json::Value> {
        match self
            .request(AggregatorMethod::GetPrompt {
                name: namespaced_name.to_string(),
                arguments,
                timeout_ms: timeout.map(|t| t.as_millis() as u64),
            })
            .await?
        {
            AggregatorResult::CallResult { result } => Ok(result),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {:?}", other)),
        }
    }

    /// Refresh: disconnect from all servers and reconnect with new definitions.
    pub async fn refresh(&self, servers: Vec<McpServerDef>) -> Result<()> {
        match self.request(AggregatorMethod::Refresh { servers }).await? {
            AggregatorResult::Ok { .. } => Ok(()),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {:?}", other)),
        }
    }

    pub async fn refresh_server(&self, server_id: String) -> Result<McpServerRefreshOutcome> {
        match self.request(AggregatorMethod::RefreshServer { server_id }).await? {
            AggregatorResult::ServerRefresh { outcome } => Ok(outcome),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {other:?}")),
        }
    }

    pub async fn sandbox_enabled(&self, enabled: Vec<bool>) -> Result<()> {
        match self.request(AggregatorMethod::SandboxEnabled { enabled }).await? {
            AggregatorResult::Ok { ok: true } => Ok(()),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected sandbox slot response: {other:?}")),
        }
    }

    /// Shut down the aggregator subprocess.
    pub async fn shutdown(&self) -> Result<()> {
        match self.request(AggregatorMethod::Shutdown).await? {
            AggregatorResult::Ok { .. } => Ok(()),
            AggregatorResult::Error { error } => Err(anyhow::anyhow!(error)),
            other => Err(anyhow::anyhow!("unexpected response: {:?}", other)),
        }
    }
}

#[cfg(test)]
mod tests;
