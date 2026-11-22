//! MCP aggregator subprocess.
//!
//! Low-privilege process that manages connections to external MCP servers.
//! Communicates with capsem-process via length-prefixed MessagePack frames
//! on stdin/stdout.
//!
//! Protocol:
//! 1. First frame on stdin: msgpack Vec<McpServerDef> (server definitions)
//! 2. Aggregator connects to all enabled HTTP servers
//! 3. Enters frame-based request/response loop
//!
//! Frame format: [4 bytes big-endian payload length] [N bytes msgpack]
//!
//! Wire is full-duplex: the reader spawns one handler per request, handlers
//! send responses through an mpsc channel, and a single writer task drains
//! the channel to stdout. Out-of-order responses are fine because the
//! capsem-process driver routes by request id.
//!
//! This subprocess intentionally has NO access to the VM, session DB,
//! filesystem, or service IPC. Upstream HTTP and builtin peers are supplied
//! through inherited, session-bound coordinator capabilities.

use std::sync::{Arc, RwLock};

use anyhow::{ensure, Context, Result};
use capsem_mcp_transport::native_worker::PreparedMcpWorker;
use capsem_proto::mcp_worker::McpHttpRole;
use clap::Parser;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use capsem_proto::mcp_aggregator::*;
use capsem_proto::mcp_contracts::McpServerDef;

use crate::server_manager::{discovery, McpServerManager};

async fn write_bounded_response<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    response: &AggregatorResponse,
) -> Result<()> {
    match write_frame(writer, response).await {
        Err(error) if error.downcast_ref::<AggregatorFrameTooLarge>().is_some() => {
            let fallback = AggregatorResponse {
                id: response.id,
                body: AggregatorResult::Error {
                    error: "MCP result exceeds the aggregator frame limit; the tool may already have run".to_string(),
                },
            };
            write_frame(writer, &fallback).await
        }
        result => result,
    }
}

#[derive(Parser, Debug)]
#[command(name = "capsem-mcp-aggregator", version, about = "MCP aggregator subprocess")]
struct Args {
    /// PID of the parent process
    #[arg(long)]
    parent_pid: Option<u32>,

    /// Path for the singleton lockfile
    #[arg(long)]
    lock_path: Option<std::path::PathBuf>,
}

pub async fn run(vm_id: String, trace_id: String) -> Result<()> {
    // JSON output to stderr (capsem-process redirects it to
    // mcp-aggregator.stderr.log in the VM's session dir). Matches the
    // format capsem-process + capsem-service already emit, so every
    // host-side log is machine-parseable with the same schema.
    let _telemetry_guard = capsem_foundation::telemetry::init(capsem_foundation::telemetry::TelemetryConfig {
        service: "capsem-mcp-aggregator",
        sink: capsem_foundation::telemetry::LogSink::Stderr,
        default_filter: "capsem_mcp_aggregator=info",
    })?;

    // Root span: every log inherits `vm_id` and `trace_id` as
    // structured fields, so lines in mcp-aggregator.stderr.log can be
    // correlated with parent/service telemetry. `unknown` fallbacks let
    // the binary still run if invoked standalone (dev/debug), without
    // panicking.
    let root_span = tracing::info_span!("aggregator", vm_id = %vm_id, trace_id = %trace_id);
    let _root_span_guard = root_span.enter();

    let args = Args::parse();

    let parent = args.parent_pid.context("MCP aggregator requires a parent")?;
    ensure!(
        capsem_guard::parent_is_expected(parent),
        "MCP aggregator parent mismatch"
    );
    let lock = args.lock_path.context("MCP aggregator requires its singleton lock")?;
    let _singleton = capsem_guard::Singleton::try_acquire(&lock)?.context("MCP aggregator already running")?;
    let worker = PreparedMcpWorker::from_stdin(McpHttpRole::Aggregator)
        .await?
        .confine_and_ready()
        .await?;
    capsem_guard::watch_parent_or_exit(Some(parent))?;

    info!("capsem-mcp-aggregator starting");

    let (mut stdin, mut stdout) = worker.control.into_split();

    // Step 1: Read server definitions from first frame on stdin.
    let defs: Vec<McpServerDef> = read_frame(&mut stdin)
        .await
        .context("failed to read server definitions")?
        .context("stdin closed before server definitions")?;

    info!(count = defs.len(), "received server definitions");

    // Step 2: Initialize connections to all enabled HTTP servers BEFORE
    // installing the manager into the shared lock. `initialize_all` is async
    // and would otherwise need to run while holding the sync RwLock guard.
    let mut mgr = McpServerManager::confined(defs, worker.http, worker.spawn.context("MCP spawn grant missing")?);
    if let Err(e) = mgr.initialize_static().await {
        warn!(error = %e, "some MCP servers failed to initialize");
    }
    let manager = Arc::new(RwLock::new(mgr));
    let definitions_gate = Arc::new(tokio::sync::Mutex::new(()));

    info!("aggregator ready, entering pipelined request loop");

    // Pipelined session: the reader spawns one handler per request and hands
    // the response back to a single writer task via mpsc. The capsem-process
    // driver matches responses to requests by `id`, so out-of-order delivery
    // is fine. Channel depth 256 is large enough that handlers don't normally
    // block on send, small enough that a stuck writer creates backpressure on
    // the reader instead of growing memory unbounded.
    let (resp_tx, mut resp_rx) = mpsc::channel::<AggregatorResponse>(capsem_proto::MCP_WORKER_QUEUE_CAPACITY);
    let mut handlers = tokio::task::JoinSet::new();
    let mut shutdown_id = None;

    let writer_task = tokio::spawn(async move {
        while let Some(resp) = resp_rx.recv().await {
            if let Err(e) = write_bounded_response(&mut stdout, &resp).await {
                error!(error = %e, "failed to write response frame");
                break;
            }
        }
    });

    let reader_result: Result<()> = async {
        loop {
            let request = tokio::select! {
                biased;
                () = resp_tx.closed() => return Ok(()),
                _ = handlers.join_next(), if !handlers.is_empty() => continue,
                request = read_next_request(&mut stdin) => request,
            };
            let Some(req) = request else {
                return Ok(());
            };

            // Ack Shutdown synchronously on the reader path so we can break
            // out cleanly without depending on a spawned handler completing.
            if matches!(req.method, AggregatorMethod::Shutdown) {
                shutdown_id = Some(req.id);
                return Ok(());
            }

            if handlers.len() >= capsem_proto::MCP_WORKER_QUEUE_CAPACITY {
                resp_tx
                    .send(AggregatorResponse {
                        id: req.id,
                        body: AggregatorResult::Error {
                            error: "MCP worker request capacity reached".into(),
                        },
                    })
                    .await
                    .context("MCP response channel closed")?;
                continue;
            }

            let mgr_h = Arc::clone(&manager);
            let gate = definitions_gate.clone();
            let tx_h = resp_tx.clone();
            handlers.spawn(async move {
                let resp = match req.method {
                    AggregatorMethod::RefreshServer { .. } => {
                        let id = req.id;
                        let refresh = async {
                            let _change = gate.lock().await;
                            handle_request(&mgr_h, req).await
                        };
                        tokio::time::timeout(discovery::REFRESH_TIMEOUT, refresh)
                            .await
                            .unwrap_or(AggregatorResponse {
                                id,
                                body: AggregatorResult::ServerRefresh {
                                    outcome: McpServerRefreshOutcome::Failed,
                                },
                            })
                    }
                    AggregatorMethod::Refresh { .. } | AggregatorMethod::SandboxEnabled { .. } => {
                        let _change = gate.lock().await;
                        handle_request(&mgr_h, req).await
                    }
                    _ => {
                        start_sandbox_servers(&mgr_h, &gate, &req.method).await;
                        handle_request(&mgr_h, req).await
                    }
                };
                if tx_h.send(resp).await.is_err() {
                    debug!("aggregator writer channel closed; dropping response");
                }
            });
        }
    }
    .await;

    handlers.abort_all();
    while handlers.join_next().await.is_some() {}

    // Drain server connections outside any lock. Take ownership of the running
    // map under a brief write guard, then await cancellation after the guard
    // drops.
    let drain_fut = {
        let mut mgr = manager.write().expect("manager rwlock poisoned");
        mgr.drain_running()
    };
    drain_fut.await;

    // Closing is acknowledged after requests and server connections are drained.
    if let Some(id) = shutdown_id {
        let _ = resp_tx
            .send(AggregatorResponse {
                id,
                body: AggregatorResult::Ok { ok: true },
            })
            .await;
    }
    drop(resp_tx);
    let _ = writer_task.await;

    reader_result
}

async fn read_next_request<R>(reader: &mut R) -> Option<AggregatorRequest>
where
    R: tokio::io::AsyncRead + Unpin,
{
    match read_frame(reader).await {
        Ok(Some(request)) => Some(request),
        Ok(None) => {
            info!("stdin closed, shutting down");
            None
        }
        Err(error) => {
            error!(%error, "failed to read request frame");
            None
        }
    }
}

async fn start_sandbox_servers(
    manager: &RwLock<McpServerManager>,
    gate: &tokio::sync::Mutex<()>,
    method: &AggregatorMethod,
) {
    use capsem_proto::mcp_contracts::{parse_namespaced, parse_resource_uri};
    let server = match method {
        AggregatorMethod::ListServers
        | AggregatorMethod::ListTools
        | AggregatorMethod::ListResources
        | AggregatorMethod::ListPrompts => None,
        AggregatorMethod::CallTool { name, .. } | AggregatorMethod::GetPrompt { name, .. } => {
            let Some((server, _)) = parse_namespaced(name) else {
                return;
            };
            Some(server)
        }
        AggregatorMethod::ReadResource { uri, .. } => {
            let Some((server, _)) = parse_resource_uri(uri) else {
                return;
            };
            Some(server)
        }
        _ => return,
    };
    if manager
        .read()
        .expect("manager rwlock poisoned")
        .pending_sandbox(server)
        .is_none()
    {
        return;
    }
    let _change = gate.lock().await;
    let pending = manager.read().expect("manager rwlock poisoned").pending_sandbox(server);
    if let Some(mut staged) = pending {
        if let Err(error) = staged.initialize_all().await {
            warn!(%error, "sandbox MCP discovery failed");
        }
        manager
            .write()
            .expect("manager rwlock poisoned")
            .publish_staged_servers(staged);
    }
}

async fn handle_request(manager: &Arc<RwLock<McpServerManager>>, req: AggregatorRequest) -> AggregatorResponse {
    let id = req.id;

    match req.method {
        AggregatorMethod::ListServers => {
            let mgr = manager.read().expect("manager rwlock poisoned");
            let servers = mgr
                .definitions()
                .iter()
                .map(|d| AggregatorServerStatus {
                    name: d.name.clone(),
                    url: d.url.clone(),
                    enabled: d.enabled,
                    source: d.source.clone(),
                    is_stdio: d.is_stdio(),
                    connected: mgr.is_running(&d.name),
                    tool_count: mgr.tool_count_for_server(&d.name),
                    resource_count: mgr
                        .resource_catalog()
                        .iter()
                        .filter(|r| r.server_name == d.name)
                        .count(),
                    prompt_count: mgr.prompt_catalog().iter().filter(|p| p.server_name == d.name).count(),
                })
                .collect();
            drop(mgr);
            AggregatorResponse {
                id,
                body: AggregatorResult::Servers { servers },
            }
        }

        AggregatorMethod::ListTools => {
            let tools = manager.read().expect("manager rwlock poisoned").tool_catalog().to_vec();
            AggregatorResponse {
                id,
                body: AggregatorResult::Tools { tools },
            }
        }

        AggregatorMethod::ListResources => {
            let resources = manager
                .read()
                .expect("manager rwlock poisoned")
                .resource_catalog()
                .to_vec();
            AggregatorResponse {
                id,
                body: AggregatorResult::Resources { resources },
            }
        }

        AggregatorMethod::ListPrompts => {
            let prompts = manager
                .read()
                .expect("manager rwlock poisoned")
                .prompt_catalog()
                .to_vec();
            AggregatorResponse {
                id,
                body: AggregatorResult::Prompts { prompts },
            }
        }

        AggregatorMethod::CallTool {
            name,
            arguments,
            timeout_ms,
        } => {
            // Resolve the dispatch under a sync read guard, then drop the
            // guard before awaiting the rmcp RPC. Concurrent CallTool
            // handlers proceed in parallel; the read lock never crosses an
            // `.await`.
            let dispatch = manager.read().expect("manager rwlock poisoned").dispatch_call_tool(
                &name,
                arguments,
                timeout_ms.map(std::time::Duration::from_millis),
            );
            match dispatch {
                Ok(fut) => match fut.await {
                    Ok(resp) => AggregatorResponse {
                        id,
                        body: AggregatorResult::CallResult {
                            result: resp.result.unwrap_or(serde_json::Value::Null),
                        },
                    },
                    Err(e) => AggregatorResponse {
                        id,
                        body: AggregatorResult::Error {
                            error: format!("{e:#}"),
                        },
                    },
                },
                Err(e) => AggregatorResponse {
                    id,
                    body: AggregatorResult::Error {
                        error: format!("{e:#}"),
                    },
                },
            }
        }

        AggregatorMethod::ReadResource { uri, timeout_ms } => {
            let dispatch = manager
                .read()
                .expect("manager rwlock poisoned")
                .dispatch_read_resource(&uri, timeout_ms.map(std::time::Duration::from_millis));
            match dispatch {
                Ok(fut) => match fut.await {
                    Ok(resp) => AggregatorResponse {
                        id,
                        body: AggregatorResult::CallResult {
                            result: resp.result.unwrap_or(serde_json::Value::Null),
                        },
                    },
                    Err(e) => AggregatorResponse {
                        id,
                        body: AggregatorResult::Error {
                            error: format!("{e:#}"),
                        },
                    },
                },
                Err(e) => AggregatorResponse {
                    id,
                    body: AggregatorResult::Error {
                        error: format!("{e:#}"),
                    },
                },
            }
        }

        AggregatorMethod::GetPrompt {
            name,
            arguments,
            timeout_ms,
        } => {
            let dispatch = manager.read().expect("manager rwlock poisoned").dispatch_get_prompt(
                &name,
                arguments,
                timeout_ms.map(std::time::Duration::from_millis),
            );
            match dispatch {
                Ok(fut) => match fut.await {
                    Ok(resp) => AggregatorResponse {
                        id,
                        body: AggregatorResult::CallResult {
                            result: resp.result.unwrap_or(serde_json::Value::Null),
                        },
                    },
                    Err(e) => AggregatorResponse {
                        id,
                        body: AggregatorResult::Error {
                            error: format!("{e:#}"),
                        },
                    },
                },
                Err(e) => AggregatorResponse {
                    id,
                    body: AggregatorResult::Error {
                        error: format!("{e:#}"),
                    },
                },
            }
        }

        AggregatorMethod::Refresh { servers } => {
            debug!(count = servers.len(), "refreshing server definitions");

            // Drain old running servers without holding the lock across .await.
            let drain_fut = {
                let mut mgr = manager.write().expect("manager rwlock poisoned");
                mgr.drain_running()
            };
            drain_fut.await;

            // Build and initialize the replacement manager off the lock,
            // then swap it in under a brief write guard.
            let mut new_mgr = manager.read().expect("manager rwlock poisoned").replacement(servers);
            if let Err(e) = new_mgr.initialize_static().await {
                warn!(error = %e, "some servers failed during refresh");
            }
            *manager.write().expect("manager rwlock poisoned") = new_mgr;

            AggregatorResponse {
                id,
                body: AggregatorResult::Ok { ok: true },
            }
        }

        AggregatorMethod::RefreshServer { server_id } => AggregatorResponse {
            id,
            body: AggregatorResult::ServerRefresh {
                outcome: discovery::refresh_server(manager, &server_id).await,
            },
        },

        AggregatorMethod::SandboxEnabled { enabled } => {
            let result = manager
                .write()
                .expect("manager rwlock poisoned")
                .update_sandbox_enabled(&enabled);
            AggregatorResponse {
                id,
                body: match result {
                    Ok(()) => AggregatorResult::Ok { ok: true },
                    Err(error) => AggregatorResult::Error {
                        error: error.to_string(),
                    },
                },
            }
        }

        AggregatorMethod::Shutdown => {
            // The reader path acks Shutdown directly before this handler runs,
            // so this branch is only reached if a stray Shutdown gets spawned
            // (it shouldn't). Drain and ack defensively.
            info!("shutdown reached spawned handler -- draining defensively");
            let drain_fut = {
                let mut mgr = manager.write().expect("manager rwlock poisoned");
                mgr.drain_running()
            };
            drain_fut.await;
            AggregatorResponse {
                id,
                body: AggregatorResult::Ok { ok: true },
            }
        }
    }
}

#[cfg(test)]
mod tests;
