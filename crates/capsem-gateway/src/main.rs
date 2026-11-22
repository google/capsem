mod auth;
mod cors;
mod events;
mod listener;
mod metric_export;
mod preview;
mod proxy;
mod schema;
mod service_client;
mod service_grant;
mod status;
mod stream;
mod surface;

use std::net::SocketAddr;
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use clap::Parser;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::info;

use crate::auth::{AuthFailureTracker, AuthState};
use crate::service_client::ServiceClient;
use crate::status::StatusCache;

#[cfg(test)]
use capsem_foundation::unix::worker_sandbox::EXECUTION_PROBE;

#[derive(Parser, Debug)]
#[command(name = "capsem-gateway", version, about = "TCP-to-UDS gateway for capsem-service")]
struct Args {
    /// TCP port to listen on (0 = OS-assigned)
    #[arg(long, default_value_t = 19222)]
    port: u16,

    /// Path to capsem-service UDS socket
    #[arg(long)]
    uds_path: Option<PathBuf>,

    /// Directory for runtime files (gateway.token / gateway.port / gateway.pid).
    /// Overrides CAPSEM_RUN_DIR env var and the default $HOME/.capsem/run.
    #[arg(long)]
    run_dir: Option<PathBuf>,

    /// Run in foreground (default: true, placeholder for daemonization)
    #[arg(long, default_value_t = true)]
    foreground: bool,

    /// PID of the capsem-service that spawned us. The gateway is a companion
    /// process: it refuses to start without a live parent service and exits
    /// the moment that parent dies. See capsem-guard.
    #[arg(long)]
    parent_pid: Option<u32>,

    /// Path for the singleton lockfile (overrides default under run_dir).
    #[arg(long)]
    lock_path: Option<PathBuf>,

    /// Receive coordinator-minted service and owner connections over stdin.
    #[arg(long, default_value_t = false)]
    service_grant_stdin: bool,
}

pub struct AppState {
    pub token: String,
    pub uds_path: PathBuf,
    pub service_client: ServiceClient,
    pub status_cache: StatusCache,
    pub auth_failures: AuthFailureTracker,
    /// Broadcast channel for real-time events to WebSocket /events clients.
    pub(crate) events_tx: tokio::sync::broadcast::Sender<events::Event>,
    pub previews: preview::PreviewState,
}

fn main() -> Result<()> {
    let args = Args::parse();
    // SAFETY: argument parsing has opened no descriptors or threads; process
    // entry still precedes telemetry, descriptor owners and runtime threads.
    unsafe { capsem_foundation::unix::fd::close_inherited_descriptors()? };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(run(args))
}

async fn run(args: Args) -> Result<()> {
    let run_dir = gateway_run_dir(&args);
    let _ = std::fs::create_dir_all(&run_dir);
    let log_path = run_dir.join("gateway.log");
    let log_sink = capsem_foundation::telemetry::prepare_file_sink(&log_path)?;

    // Companion guards: refuse to run without a live parent service, and
    // refuse if another gateway already holds the singleton lock for this
    // run_dir. Both conditions are expected (stale launch, double-spawn race)
    // and resolved by exiting 0 -- standalone launches become no-ops.
    let lock_path = args.lock_path.clone().unwrap_or_else(|| run_dir.join("gateway.lock"));
    let Some(parent_pid) = args
        .parent_pid
        .filter(|parent_pid| capsem_guard::parent_is_expected(*parent_pid))
    else {
        return Ok(());
    };
    let Some(_singleton) = capsem_guard::Singleton::try_acquire(&lock_path)? else {
        return Ok(());
    };
    anyhow::ensure!(
        args.service_grant_stdin,
        "capsem-gateway requires a coordinator descriptor grant channel"
    );
    let uds_path = args.uds_path.unwrap_or_else(|| run_dir.join("service.sock"));
    let service_socket_missing = !uds_path.exists();

    // Bind TCP listener first so the runtime file records the real bound port
    // (args.port may be 0 to request an OS-assigned port).
    let addr = SocketAddr::from(([127, 0, 0, 1], args.port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .context("failed to bind TCP listener")?;
    let bound_port = listener.local_addr().context("failed to read bound TCP port")?.port();

    let preview_listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .context("failed to bind preview listener")?;
    let preview_port = preview_listener.local_addr()?.port();

    // Prepare private marker descriptors before confinement. Their empty files
    // are not readiness; the complete token is stamped only after confinement.
    let token = auth::generate_token();
    let mut auth_state = AuthState::prepare(&run_dir)?;

    let (events_tx, _) = tokio::sync::broadcast::channel(64);
    // SAFETY: the service gives this child sole ownership of stdin as its
    // descriptor grant socket. No standard-input owner has been created.
    let grant_socket = unsafe { std::os::unix::net::UnixStream::from_raw_fd(0) };

    confine_gateway(&auth_state, &uds_path, listener.local_addr()?, &log_path)?;

    let _telemetry_guard = capsem_foundation::telemetry::init(capsem_foundation::telemetry::TelemetryConfig {
        service: "capsem-gateway",
        sink: log_sink,
        // tower_http + hyper at debug so request-level and connection-level
        // failures (parse errors, early RST, malformed headers) land in the
        // gateway log; without these, auth-path flakes surface as curl "000"
        // with nothing on the gateway side to explain it.
        default_filter: "capsem_gateway=info,tower_http=debug,hyper=info",
    })?;
    capsem_foundation::telemetry::install_panic_logger("capsem-gateway");
    capsem_guard::watch_parent_or_exit(Some(parent_pid))?;

    if service_socket_missing {
        tracing::warn!(path = %uds_path.display(), "service socket not found -- requests will return 502 until service starts");
    }
    let grants = service_grant::GatewayGrantClient::start(grant_socket)?;
    grants
        .register_operator(&token)
        .await
        .context("register operator authority with service")?;
    let metric_export = metric_export::start(grants.clone());
    let service_client = ServiceClient::granted(grants);
    let state = Arc::new(AppState {
        token,
        uds_path: uds_path.clone(),
        service_client,
        status_cache: StatusCache::new(),
        auth_failures: AuthFailureTracker::new(),
        events_tx,
        previews: preview::PreviewState::new(preview_port, bound_port),
    });

    let preview_state = state.clone();
    tokio::spawn(async move {
        preview::serve(preview_listener, preview_state).await;
    });

    let app = gateway_router(state.clone());

    // Subscribe before advertising the gateway so early clients can receive
    // queue changes as soon as their WebSocket opens.
    let event_relay = events::start(&state).await;

    auth_state.publish(&state.token, bound_port, preview_port)?;

    info!(
        port = bound_port,
        token_path = %auth_state.token_path.display(),
        uds_path = %state.uds_path.display(),
        version = env!("CARGO_PKG_VERSION"),
        "capsem-gateway listening"
    );

    // Graceful shutdown on SIGTERM/SIGINT
    let result = axum::serve(
        listener::low_latency(listener),
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        info!("shutting down");
    })
    .await;
    event_relay.abort();
    metric_export::stop(metric_export).await;
    result.context("server error")?;

    Ok(())
}

fn gateway_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(handle_health))
        .route("/health", get(handle_health))
        .route("/status", get(status::handle_status))
        .route("/events", get(handle_events_ws))
        .merge(schema::routes())
        .merge(surface::routes())
        .merge(service_proxy_routes())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::predicate(|origin, _| cors::is_allowed_origin(origin)))
                .allow_methods(tower_http::cors::Any)
                .allow_headers(tower_http::cors::Any),
        )
        .layer(axum::middleware::from_fn_with_state(
            capsem_telemetry::http::Component::Gateway,
            capsem_telemetry::http::observe,
        ))
        .with_state(state)
}

#[cfg(target_os = "linux")]
fn confine_gateway(
    _auth_state: &AuthState,
    uds_path: &std::path::Path,
    listener: SocketAddr,
    _log_path: &std::path::Path,
) -> Result<()> {
    use capsem_foundation::unix::worker_sandbox::{Policy, Role};
    capsem_foundation::unix::worker_sandbox::confine(&Policy::new(Role::Gateway))
        .context("confine gateway before readiness")?;
    attest_gateway(uds_path, listener)
}

#[cfg(target_os = "macos")]
fn confine_gateway(
    auth_state: &AuthState,
    uds_path: &std::path::Path,
    listener: SocketAddr,
    log_path: &std::path::Path,
) -> Result<()> {
    use capsem_foundation::unix::worker_sandbox::{Access, Policy, Role};
    let policy = Policy::new(Role::Gateway)
        .allow(&auth_state.token_path, Access::ReadWrite)
        .allow(&auth_state.port_path, Access::ReadWrite)
        .allow(&auth_state.pid_path, Access::ReadWrite)
        .allow(&auth_state.preview_port_path, Access::ReadWrite)
        .allow(log_path, Access::ReadWrite);
    capsem_foundation::unix::worker_sandbox::confine(&policy).context("confine gateway before readiness")?;
    attest_gateway(uds_path, listener)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn attest_gateway(uds_path: &std::path::Path, listener: SocketAddr) -> Result<()> {
    require_denied(std::fs::File::open("/etc/passwd"), "read ambient host files")?;
    require_denied(std::net::TcpStream::connect(listener), "dial TCP directly")?;
    require_denied(
        std::os::unix::net::UnixStream::connect(uds_path),
        "dial control sockets by path",
    )?;
    capsem_foundation::unix::worker_sandbox::attest_execution_denied()
        .context("prove gateway process execution is denied")?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn confine_gateway(
    _auth_state: &AuthState,
    _uds_path: &std::path::Path,
    _listener: SocketAddr,
    _log_path: &std::path::Path,
) -> Result<()> {
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn require_denied<T>(result: std::io::Result<T>, operation: &str) -> Result<()> {
    match result {
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => Ok(()),
        Err(error) => anyhow::bail!("gateway confinement did not prove it cannot {operation}: {error}"),
        Ok(_) => anyhow::bail!("gateway confinement allowed it to {operation}"),
    }
}

fn gateway_run_dir(args: &Args) -> PathBuf {
    args.run_dir
        .clone()
        .unwrap_or_else(capsem_foundation::paths::capsem_run_dir)
}

fn service_proxy_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/version", get(proxy::handle_proxy))
        .route("/restart", post(proxy::handle_proxy))
        .route("/update/status", get(proxy::handle_proxy))
        .route("/system/status", get(proxy::handle_proxy))
        .route("/update/check", post(proxy::handle_proxy))
        .route("/update/apply", post(proxy::handle_proxy))
        .route("/networks", get(proxy::handle_proxy).post(proxy::handle_proxy))
        .route("/networks/{id}", get(proxy::handle_proxy).delete(proxy::handle_proxy))
        .route("/networks/{id}/logs", get(proxy::handle_proxy))
        .route(
            "/networks/{id}/members/{vm_id}",
            put(proxy::handle_proxy).delete(proxy::handle_proxy),
        )
        .route("/images", get(proxy::handle_proxy))
        .route("/images/pull", post(proxy::handle_proxy))
        .route("/images/{name}/inventory", get(proxy::handle_proxy))
        .route("/proxies", post(proxy::handle_proxy))
        .route("/proxies/{id}/heartbeat", post(proxy::handle_proxy))
        .route("/proxies/{id}/stop", post(proxy::handle_proxy))
        .route("/connections", get(proxy::handle_proxy))
        .route("/connections/google/authorize", post(proxy::handle_proxy))
        .route(
            "/connections/authorizations/{transaction_id}",
            get(proxy::handle_proxy).delete(proxy::handle_proxy),
        )
        .route(
            "/connections/{connection_id}",
            get(proxy::handle_proxy).delete(proxy::handle_proxy),
        )
        .route(
            "/vms/{id}/credential-grants",
            get(proxy::handle_proxy).post(proxy::handle_proxy),
        )
        .route("/vms/{id}/credential-grants/{grant_id}", delete(proxy::handle_proxy))
        .route("/agent-access", post(proxy::handle_proxy))
        .route("/agent-access/{id}", delete(proxy::handle_proxy))
        .route("/environments/list", get(proxy::handle_proxy))
        .route("/environments/{id}/info", get(proxy::handle_proxy))
        .route("/environments/plugins/list", get(proxy::handle_proxy))
        .route("/environments/{id}/plugins/list", get(proxy::handle_proxy))
        .route("/environments/{id}/rules/list", get(proxy::handle_proxy))
        .route("/environments/{id}/skills/list", get(proxy::handle_proxy))
        .route("/environments/{id}/skills/{skill_id}/info", get(proxy::handle_proxy))
        .route("/rules/list", get(proxy::handle_proxy))
        .route("/rules/{rule_id}/info", get(proxy::handle_proxy))
        .route("/mcps/list", get(proxy::handle_proxy))
        .route("/mcps/{mcp_id}/info", get(proxy::handle_proxy))
        .route("/skills/list", get(proxy::handle_proxy))
        .route("/skills/{skill_id}/info", get(proxy::handle_proxy))
        .route("/environments/{id}/revisions/list", get(proxy::handle_proxy))
        .route(
            "/environments/{id}/revisions/{revision_id}/info",
            get(proxy::handle_proxy),
        )
        .route(
            "/environments/{id}/revisions/{revision_id}/validate",
            post(proxy::handle_proxy),
        )
        .route(
            "/environments/{id}/revisions/{revision_id}/readiness",
            get(proxy::handle_proxy),
        )
        .route(
            "/environments/{id}/revisions/{revision_id}/image-update",
            get(proxy::handle_proxy),
        )
        .route("/environments/create", post(proxy::handle_proxy))
        .route("/environments/{id}/changes", post(proxy::handle_proxy))
        .route("/environments/{id}/apply", post(proxy::handle_proxy))
        .route("/environments/{id}/apply/preview", post(proxy::handle_proxy))
        .route("/environments/{id}/promote", post(proxy::handle_proxy))
        .route("/requests/list", get(proxy::handle_proxy))
        .route("/requests/{id}/info", get(proxy::handle_proxy))
        .route("/requests/{id}/resolve", post(proxy::handle_proxy))
        .route("/vms/create", post(proxy::handle_proxy))
        .route("/vms/managed/{request_id}/claim", post(proxy::handle_proxy))
        .route("/vms/managed/{request_id}/close", post(proxy::handle_proxy))
        .route("/vms/list", get(proxy::handle_proxy))
        .route("/vms/{id}/info", get(proxy::handle_proxy))
        .route("/vms/{id}/skills/list", get(proxy::handle_proxy))
        .route("/vms/{id}/mcps", get(proxy::handle_proxy))
        .route("/vms/{id}/mcps/{server_id}/tools", get(proxy::handle_proxy))
        .route("/vms/{id}/mcps/{server_id}/refresh", post(proxy::handle_proxy))
        .route(
            "/vms/{id}/mcps/{server_id}/tools/{tool_id}/call",
            post(proxy::handle_proxy),
        )
        .route("/vms/{id}/skills/{skill_id}/info", get(proxy::handle_proxy))
        .route("/vms/{id}/readiness", get(proxy::handle_proxy))
        .route("/vms/{id}/status", get(proxy::handle_proxy))
        .route("/vms/{id}/container", get(proxy::handle_proxy))
        .route("/vms/{id}/stream", get(stream::handle_stream_tunnel))
        .route(
            "/vms/{id}/exposures",
            get(proxy::handle_proxy).post(proxy::handle_proxy),
        )
        .route("/vms/{id}/exposures/{exposure_id}", delete(proxy::handle_proxy))
        .route(
            "/vms/{id}/exposures/{exposure_id}/preview-session",
            post(preview::create_session).delete(proxy::handle_proxy),
        )
        .route("/vms/{id}/logs", get(proxy::handle_proxy))
        .route("/vms/{id}/exec", post(proxy::handle_proxy))
        .route("/vms/{id}/stop", post(proxy::handle_proxy))
        .route("/vms/{id}/pause", post(proxy::handle_proxy))
        .route("/vms/{id}/delete", delete(proxy::handle_proxy))
        .route("/vms/{id}/start", post(proxy::handle_proxy))
        .route("/vms/{id}/resume", post(proxy::handle_proxy))
        .route("/vms/{id}/save", post(proxy::handle_proxy))
        .route("/vms/{id}/save/status", get(proxy::handle_proxy))
        .route("/vms/{id}/fork/status", get(proxy::handle_proxy))
        .route("/purge", post(proxy::handle_proxy))
        .route("/run", post(proxy::handle_proxy))
        .route("/stats", get(proxy::handle_proxy))
        .route("/vms/{id}/stats/summary", get(proxy::handle_proxy))
        .route("/vms/{id}/stats/detail", get(proxy::handle_proxy))
        .route("/service-logs", get(proxy::handle_proxy))
        .route("/triage", get(proxy::handle_proxy))
        .route("/panics", get(proxy::handle_proxy))
        .route("/host-logs/{name}", get(proxy::handle_proxy))
        .route("/vms/{id}/bodies/export.warc.gz", get(proxy::handle_proxy))
        .route("/vms/{id}/bodies/{event_id}", get(proxy::handle_proxy))
        .route("/vms/{id}/timeline", get(proxy::handle_proxy))
        .route("/vms/{id}/security/latest", get(proxy::handle_proxy))
        .route("/vms/{id}/security/asks", get(proxy::handle_proxy))
        .route("/vms/{id}/browser/acknowledge", post(proxy::handle_proxy))
        .route("/vms/{id}/security/asks/{ask_id}/resolve", post(proxy::handle_proxy))
        .route("/vms/{id}/security/status", get(proxy::handle_proxy))
        .route("/vms/{id}/detection/latest", get(proxy::handle_proxy))
        .route("/vms/{id}/detection/status", get(proxy::handle_proxy))
        .route("/vms/{id}/enforcement/latest", get(proxy::handle_proxy))
        .route("/vms/{id}/enforcement/status", get(proxy::handle_proxy))
        .route("/security/latest", get(proxy::handle_proxy))
        .route("/security/status", get(proxy::handle_proxy))
        .route("/enforcement/latest", get(proxy::handle_proxy))
        .route("/enforcement/status", get(proxy::handle_proxy))
        .route("/detection/latest", get(proxy::handle_proxy))
        .route("/detection/status", get(proxy::handle_proxy))
        .route("/assets/status", get(proxy::handle_proxy))
        .route("/assets/ensure", post(proxy::handle_proxy))
        .route("/plugins/list", get(proxy::handle_proxy))
        .route("/credentials/inject", post(proxy::handle_proxy))
        .route("/plugins/credential_broker/credentials/info", get(proxy::handle_proxy))
        .route(
            "/plugins/credential_broker/credentials/reload",
            post(proxy::handle_proxy),
        )
        .route("/plugins/{plugin_id}/info", get(proxy::handle_proxy))
        .route("/plugins/{plugin_id}/edit", patch(proxy::handle_proxy))
        .route("/vms/{id}/fork", post(proxy::handle_proxy))
        .route("/settings/info", get(proxy::handle_proxy))
        .route("/settings/edit", patch(proxy::handle_proxy))
        .route("/corp/info", get(proxy::handle_proxy))
        .route("/corp/edit", put(proxy::handle_proxy))
        .route("/corp/validate", post(proxy::handle_proxy))
        .route("/corp/reload", post(proxy::handle_proxy))
        .route("/mcp/info", get(proxy::handle_proxy))
        .route("/mcp/servers/list", get(proxy::handle_proxy))
        .route("/mcp/default/info", get(proxy::handle_proxy))
        .route("/mcp/default/edit", patch(proxy::handle_proxy))
        .route("/mcp/servers/{server_id}/tools/list", get(proxy::handle_proxy))
        .route("/mcp/servers/{server_id}/refresh", post(proxy::handle_proxy))
        .route(
            "/mcp/servers/{server_id}/tools/{tool_id}/call",
            post(proxy::handle_proxy),
        )
        .route("/vms/{id}/history", get(proxy::handle_proxy))
        .route("/vms/{id}/history/processes", get(proxy::handle_proxy))
        .route("/vms/{id}/history/counts", get(proxy::handle_proxy))
        .route("/vms/{id}/history/transcript", get(proxy::handle_proxy))
        .route("/vms/{id}/files/list", get(proxy::handle_proxy))
        .route(
            "/vms/{id}/files/content",
            get(proxy::handle_proxy).post(proxy::handle_proxy),
        )
}

async fn handle_health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "service_socket": state.uds_path.display().to_string(),
    }))
}

/// WebSocket endpoint for real-time events (VM state changes, progress, etc.).
///
/// Clients receive an event type and its minimal invalidation payload.
async fn handle_events_ws(
    ws: axum::extract::WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let mut rx = state.events_tx.subscribe();
    ws.on_upgrade(|mut socket| async move {
        use axum::extract::ws::Message;
        loop {
            tokio::select! {
                msg = rx.recv() => {
                    match msg {
                        Ok(events::Event::Message(text)) => {
                            if !matches!(tokio::time::timeout(events::IO_TIMEOUT, socket.send(Message::Text(text.into()))).await, Ok(Ok(()))) {
                                break;
                            }
                        }
                        Ok(events::Event::Discontinuity) | Err(_) => break,
                    }
                }
                frame = socket.recv() => {
                    match frame {
                        Some(Ok(Message::Ping(data))) => {
                            if socket.send(Message::Pong(data)).await.is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => break,
                        Some(Err(_)) => break,
                        _ => {}
                    }
                }
            }
        }
    })
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to register SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await.ok();
    }
}

#[cfg(test)]
mod tests;
