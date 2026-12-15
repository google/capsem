//! Browser preview admission. Workload bytes never pass through this process:
//! authenticated connected sockets are handed to the VM owner's confined
//! router, which performs the HTTP filtering and streaming.

use crate::AppState;
use anyhow::Context;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use capsem_api::{
    PreviewAdmissionKind, PreviewBootstrapExchangeRequest, PreviewBootstrapExchangeResponse,
    PreviewConnectionAdmissionRequest, PreviewConnectionAdmissionResponse, PreviewSessionMaterial,
    PreviewSessionResponse,
};
use capsem_foundation::unix::router_channel::{Receiver, Sender};
use capsem_proto::privatelink::{decode_seat_frame, seat_frame, SEAT_PREVIEW};
use http_body_util::BodyExt;
use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

mod embedded;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BOOTSTRAP_BODY_BYTES: usize = 256;
const SERVICE_RESPONSE_BYTES: usize = 64 * 1024;
const HEADER_DEADLINE: Duration = Duration::from_secs(5);
const HANDOFF_DEADLINE: Duration = Duration::from_secs(5);
/// Connections admitted at once. Each one costs a task, a peek buffer and a
/// service round trip before it becomes the VM owner's problem, so a local
/// process opening sockets and stalling cannot grow the gateway without bound.
const MAX_ADMITTING_CONNECTIONS: usize = 64;
use capsem_proto::{PREVIEW_COOKIE, PREVIEW_SESSION_LIFETIME_SECS};

/// Sessions remembered per origin for serving a surface's client. The VM
/// owner bounds the sessions themselves; this only bounds the gateway's copy.
const MAX_SCOPE_SESSIONS: usize = 16;

#[derive(Clone)]
struct Scope {
    vm_id: String,
    exposure_id: String,
    owner_generation: String,
    expires: Instant,
    /// The exposure is an image's Xpra surface: the gateway serves its client
    /// under `surface::CLIENT_ROOT` on this origin.
    surface: bool,
    /// Sessions this gateway set as cookies on this origin, and when each
    /// ends. Only the surface client is served against them; every
    /// connection to the workload is still admitted by the VM owner.
    sessions: Vec<(String, Instant)>,
}

impl Scope {
    fn issued(&self, cookie: &str) -> bool {
        let now = Instant::now();
        self.sessions
            .iter()
            .any(|(session, expires)| *expires > now && crate::auth::token_matches(cookie, session))
    }
}

pub struct PreviewState {
    port: u16,
    gateway_port: u16,
    scopes: Mutex<HashMap<String, Scope>>,
}

impl PreviewState {
    pub fn new(port: u16, gateway_port: u16) -> Self {
        Self {
            port,
            gateway_port,
            scopes: Mutex::new(HashMap::new()),
        }
    }

    /// The preview listener's port, part of every preview origin.
    pub fn port(&self) -> u16 {
        self.port
    }

    fn scope(&self, label: &str) -> Option<Scope> {
        let now = Instant::now();
        let mut scopes = self.scopes.lock().unwrap();
        scopes.retain(|_, scope| scope.expires > now);
        scopes.get(label).cloned()
    }

    fn remember_session(&self, label: &str, session: String, lifetime: Duration) {
        let now = Instant::now();
        if let Some(scope) = self.scopes.lock().unwrap().get_mut(label) {
            scope.sessions.retain(|(_, expires)| *expires > now);
            if scope.sessions.len() == MAX_SCOPE_SESSIONS {
                scope.sessions.remove(0);
            }
            scope.sessions.push((session, now + lifetime));
        }
    }
}

pub async fn create_session(
    State(state): State<Arc<AppState>>,
    Path((vm_id, exposure_id)): Path<(String, String)>,
) -> Response {
    if !safe_id(&vm_id) || !safe_dns_label(&exposure_id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    mint(&state, vm_id, exposure_id, false).await
}

/// Ask the VM owner for a single-use bootstrap on preview exposure
/// `exposure_id` and open its origin for it. `surface` marks the exposure as
/// an image's Xpra surface, whose client this gateway serves there.
pub(crate) async fn mint(state: &AppState, vm_id: String, exposure_id: String, surface: bool) -> Response {
    let path = format!("/internal/vms/{vm_id}/exposures/{exposure_id}/preview-session");
    let material: PreviewSessionMaterial =
        match service_json(state, http::Method::POST, &path, Some(serde_json::json!({}))).await {
            Ok(material) => material,
            Err(response) => return response,
        };
    if material.exposure.id != exposure_id || material.exposure.host_port.is_some() {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let lifetime =
        Duration::from_secs(u64::from(PREVIEW_SESSION_LIFETIME_SECS) + u64::from(material.expires_in_seconds));
    let expires = Instant::now() + lifetime;
    let mut scopes = state.previews.scopes.lock().unwrap();
    let scope = scopes.entry(exposure_id.clone()).or_insert_with(|| Scope {
        vm_id: vm_id.clone(),
        exposure_id: exposure_id.clone(),
        owner_generation: material.owner_generation.clone(),
        expires,
        surface,
        sessions: Vec::new(),
    });
    // A restarted owner issued none of the sessions remembered for it.
    if scope.owner_generation != material.owner_generation || scope.vm_id != vm_id {
        scope.sessions.clear();
    }
    scope.vm_id = vm_id;
    scope.owner_generation = material.owner_generation;
    scope.expires = expires;
    scope.surface |= surface;
    drop(scopes);
    tracing::info!(%exposure_id, surface, "preview bootstrap issued");
    axum::Json(PreviewSessionResponse {
        url: format!(
            "http://{exposure_id}.localhost:{}/_capsem/bootstrap",
            state.previews.port
        ),
        bootstrap_token: material.bootstrap_token,
        expires_in_seconds: material.expires_in_seconds,
    })
    .into_response()
}

pub async fn serve(listener: tokio::net::TcpListener, state: Arc<AppState>) {
    let admitting = Arc::new(tokio::sync::Semaphore::new(MAX_ADMITTING_CONNECTIONS));
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::error!(%error, "preview listener failed");
                return;
            }
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        let Ok(permit) = Arc::clone(&admitting).try_acquire_owned() else {
            tracing::warn!("preview admission capacity reached; connection refused");
            continue;
        };
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(error) = Box::pin(handle_connection(stream, state)).await {
                tracing::debug!(%error, "preview connection refused");
            }
        });
    }
}

/// What a refused browser is told. Without a response the socket is simply
/// dropped, which a browser shows as ERR_EMPTY_RESPONSE rather than as an
/// expired preview session.
struct Refusal {
    status: &'static str,
    message: &'static str,
    error: anyhow::Error,
}

fn refuse(status: &'static str, message: &'static str, error: impl Into<anyhow::Error>) -> Refusal {
    Refusal {
        status,
        message,
        error: error.into(),
    }
}

async fn write_refusal(stream: &mut tokio::net::TcpStream, refusal: &Refusal) {
    let body = refusal.message;
    let response = format!(
        "HTTP/1.1 {}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        refusal.status,
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

struct Head {
    method: String,
    path: String,
    label: String,
    port: u16,
    cookie: Option<String>,
    origin: Option<String>,
    protocol_token: Option<String>,
    websocket: bool,
    transfer_encoded: bool,
    header_bytes: usize,
    content_length: usize,
}

async fn handle_connection(mut stream: tokio::net::TcpStream, state: Arc<AppState>) -> anyhow::Result<()> {
    match admit(&mut stream, &state).await {
        Ok(None) => Ok(()),
        Ok(Some((vm_id, admitted))) => handoff(stream, &vm_id, admitted, &state.service_client).await,
        Err(refusal) => {
            write_refusal(&mut stream, &refusal).await;
            Err(refusal.error)
        }
    }
}

/// Admit one browser connection, or say why not. `Ok(None)` means the
/// connection was answered here, as the bootstrap exchange is.
async fn admit(
    stream: &mut tokio::net::TcpStream,
    state: &Arc<AppState>,
) -> Result<Option<(String, PreviewConnectionAdmissionResponse)>, Refusal> {
    const MALFORMED: &str = "This is a Capsem preview origin and did not receive a valid HTTP request.";
    const UNKNOWN: &str = "This preview is no longer available. Reopen it from Capsem.";
    const EXPIRED: &str = "This preview session has expired. Reopen the preview from Capsem.";
    const DENIED: &str = "This preview connection was refused by the VM's policy.";

    let head = Box::pin(tokio::time::timeout(HEADER_DEADLINE, peek_head(stream)))
        .await
        .map_err(|_| {
            refuse(
                "408 Request Timeout",
                MALFORMED,
                anyhow::anyhow!("preview headers timed out"),
            )
        })?
        .map_err(|error| refuse("400 Bad Request", MALFORMED, error))?;
    validate_origin_port(&head, state.previews.port).map_err(|error| refuse("400 Bad Request", MALFORMED, error))?;
    let scope = state.previews.scope(&head.label).ok_or_else(|| {
        refuse(
            "404 Not Found",
            UNKNOWN,
            anyhow::anyhow!("unknown or expired preview origin"),
        )
    })?;
    let embed = scope.surface && head.method == "POST" && head.path == embedded::PATH;
    if embed || (head.method == "POST" && head.path == "/_capsem/bootstrap") {
        if embed {
            embedded::trusted_initiator(&head, state.previews.gateway_port)
                .map_err(|error| refuse("403 Forbidden", DENIED, error))?;
        }
        return exchange_bootstrap(stream, state, &scope, &head)
            .await
            .map(|()| None)
            .map_err(|error| refuse("400 Bad Request", EXPIRED, error));
    }
    if scope.surface && !head.websocket && head.path.starts_with(crate::surface::CLIENT_ROOT) {
        return serve_surface_client(stream, state, &scope, &head)
            .await
            .map(|()| None)
            .map_err(|error| refuse("400 Bad Request", MALFORMED, error));
    }
    let session_token = embedded::session_token(&head, &scope)
        .map_err(|error| refuse("401 Unauthorized", EXPIRED, error))?
        .ok_or_else(|| {
            refuse(
                "401 Unauthorized",
                EXPIRED,
                anyhow::anyhow!("preview session cookie missing"),
            )
        })?
        .to_owned();
    let kind = if head.websocket {
        PreviewAdmissionKind::WebsocketUpgrade
    } else {
        PreviewAdmissionKind::Request
    };
    let path = format!(
        "/internal/vms/{}/exposures/{}/preview-admission",
        scope.vm_id, scope.exposure_id
    );
    let body = serde_json::to_value(PreviewConnectionAdmissionRequest { session_token, kind })
        .map_err(|error| refuse("500 Internal Server Error", DENIED, error))?;
    let admitted: PreviewConnectionAdmissionResponse = service_json(state, http::Method::POST, &path, Some(body))
        .await
        .map_err(|response| {
            refuse(
                "403 Forbidden",
                DENIED,
                anyhow::anyhow!("preview admission refused with {}", response.status()),
            )
        })?;
    if admitted.owner_generation != scope.owner_generation {
        return Err(refuse(
            "409 Conflict",
            UNKNOWN,
            anyhow::anyhow!("preview owner generation changed"),
        ));
    }
    Ok(Some((scope.vm_id, admitted)))
}

async fn exchange_bootstrap(
    stream: &mut tokio::net::TcpStream,
    state: &AppState,
    scope: &Scope,
    head: &Head,
) -> anyhow::Result<()> {
    validate_bootstrap_head(head)?;
    let mut request = vec![0; head.header_bytes + head.content_length];
    tokio::time::timeout(HEADER_DEADLINE, stream.read_exact(&mut request)).await??;
    let body = std::str::from_utf8(&request[head.header_bytes..])?;
    let token = parse_bootstrap_token(body)?;
    let embedded_parent = if head.path == embedded::PATH && scope.surface {
        Some((
            embedded::parent_from_form(body, head, state.previews.gateway_port)?,
            crate::surface::DisplayProfile::from_form(body)?,
        ))
    } else {
        None
    };
    let path = format!(
        "/internal/vms/{}/exposures/{}/preview-bootstrap",
        scope.vm_id, scope.exposure_id
    );
    let exchanged: PreviewBootstrapExchangeResponse = service_json(
        state,
        http::Method::POST,
        &path,
        Some(serde_json::to_value(PreviewBootstrapExchangeRequest {
            bootstrap_token: token,
        })?),
    )
    .await
    .map_err(|response| anyhow::anyhow!("preview bootstrap refused with {}", response.status()))?;
    // A surface opens on its client; any other preview on the workload's root.
    let location = if scope.surface {
        crate::surface::CLIENT_ROOT
    } else {
        "/"
    };
    let response = if let Some((parent, profile)) = embedded_parent {
        let origin = format!("{}.localhost:{}", head.label, state.previews.port);
        crate::surface::embedded_response(&exchanged.session_token, &origin, &parent, profile)?
    } else {
        format!(
        "HTTP/1.1 303 See Other\r\nLocation: {location}\r\nSet-Cookie: {PREVIEW_COOKIE}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        exchanged.session_token, exchanged.expires_in_seconds
        ).into_bytes()
    };
    state.previews.remember_session(
        &head.label,
        exchanged.session_token,
        Duration::from_secs(u64::from(exchanged.expires_in_seconds)),
    );
    stream.write_all(&response).await?;
    stream.shutdown().await?;
    tracing::info!(exposure_id = %scope.exposure_id, "preview bootstrap exchanged");
    Ok(())
}

/// Answer a request for the surface's client here, without the workload: the
/// gateway serves the pinned client, and only to a browser holding a session
/// it set on this origin. The client's websocket is then admitted by the VM
/// owner like any preview connection.
async fn serve_surface_client(
    stream: &mut tokio::net::TcpStream,
    state: &AppState,
    scope: &Scope,
    head: &Head,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        head.content_length == 0 && !head.transfer_encoded,
        "surface client requests carry no body"
    );
    // Consume the request the head was peeked from, so closing after the
    // response does not reset the connection under it.
    let mut request = vec![0; head.header_bytes];
    tokio::time::timeout(HEADER_DEADLINE, stream.read_exact(&mut request)).await??;
    let authenticated = head.cookie.as_deref().is_some_and(|cookie| scope.issued(cookie));
    let origin = format!("{}.localhost:{}", head.label, state.previews.port);
    let response = crate::surface::client_response(&head.method, &head.path, authenticated, &origin);
    stream.write_all(&response).await?;
    stream.shutdown().await?;
    Ok(())
}

fn parse_bootstrap_token(body: &str) -> anyhow::Result<String> {
    let mut tokens = url::form_urlencoded::parse(body.as_bytes())
        .filter_map(|(name, value)| (name == "bootstrap_token").then(|| value.into_owned()));
    let token = tokens
        .next()
        .filter(|value| !value.is_empty())
        .context("preview bootstrap token missing")?;
    anyhow::ensure!(tokens.next().is_none(), "duplicate preview bootstrap token");
    Ok(token)
}

fn validate_origin_port(head: &Head, port: u16) -> anyhow::Result<()> {
    anyhow::ensure!(head.port == port, "preview origin port mismatch");
    Ok(())
}

fn validate_bootstrap_head(head: &Head) -> anyhow::Result<()> {
    anyhow::ensure!(
        head.content_length <= MAX_BOOTSTRAP_BODY_BYTES,
        "preview bootstrap body too large"
    );
    anyhow::ensure!(!head.transfer_encoded, "chunked preview bootstrap is unsupported");
    Ok(())
}

async fn handoff(
    stream: tokio::net::TcpStream,
    vm_id: &str,
    admitted: PreviewConnectionAdmissionResponse,
    service: &crate::service_client::ServiceClient,
) -> anyhow::Result<()> {
    let source = stream.into_std()?;
    let seat = service
        .connect_owner(vm_id, &admitted.handoff_socket)
        .await?
        .into_std()?;
    let owner = capsem_foundation::unix::peer::PeerIdentity {
        pid: capsem_foundation::unix::process::ProcessId::try_from(admitted.owner_pid)?,
        uid: admitted.owner_uid,
    };
    capsem_foundation::unix::peer::require(seat.as_fd(), owner).context("authenticate preview owner")?;
    let sender = Sender::new(seat.try_clone()?)?;
    sender
        .send(&seat_frame(SEAT_PREVIEW, admitted.handoff_token), &[source.as_raw_fd()])
        .await?;
    let receiver = Receiver::new(seat)?;
    let acknowledgement = tokio::time::timeout(HANDOFF_DEADLINE, receiver.recv()).await??;
    let (kind, token) = decode_seat_frame(&acknowledgement.bytes).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        kind == SEAT_PREVIEW && token == admitted.handoff_token && acknowledgement.fds.is_empty(),
        "invalid preview handoff acknowledgement"
    );
    tracing::debug!(owner_generation = %admitted.owner_generation, "preview socket handed to VM owner");
    Ok(())
}

/// How many times `peek_head` looked at a socket, so a test can tell parking
/// from spinning.
#[cfg(test)]
pub(super) static PEEK_ROUNDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Read the request head without consuming it, so the connected socket can be
/// handed to the VM owner's router exactly as the browser sent it.
///
/// A successful `peek` leaves the socket readable, so waiting on readability
/// again returns at once. Readiness is therefore cleared whenever a peek found
/// no new bytes, which parks this task until the browser actually sends more
/// instead of spinning a core until the header deadline.
async fn peek_head(stream: &tokio::net::TcpStream) -> anyhow::Result<Head> {
    let mut bytes = [0; MAX_HEADER_BYTES];
    let mut seen = 0;
    loop {
        stream.readable().await?;
        let count = stream.peek(&mut bytes).await?;
        anyhow::ensure!(count != 0, "preview client closed before headers");
        if let Some(end) = bytes[..count].windows(4).position(|window| window == b"\r\n\r\n") {
            return parse_head(&bytes[..end + 4]);
        }
        anyhow::ensure!(count < bytes.len(), "preview headers too large");
        #[cfg(test)]
        PEEK_ROUNDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if count == seen {
            // No new bytes: clear readiness so the next wait is an event.
            let _ = stream.try_io(tokio::io::Interest::READABLE, || {
                Err::<(), _>(std::io::ErrorKind::WouldBlock.into())
            });
        }
        seen = count;
    }
}

fn parse_head(bytes: &[u8]) -> anyhow::Result<Head> {
    let text = std::str::from_utf8(bytes)?;
    let mut lines = text.split("\r\n");
    let request = lines.next().context("preview request line missing")?;
    let mut request = request.split_whitespace();
    let method = request.next().context("preview method missing")?.to_string();
    let path = request.next().context("preview path missing")?.to_string();
    anyhow::ensure!(path.starts_with('/'), "preview request target must use origin form");
    anyhow::ensure!(request.next().is_some(), "preview HTTP version missing");
    let mut host = None;
    let mut cookie = None;
    let mut origin = None;
    let mut protocol_token = None;
    let mut websocket = false;
    let mut content_length = 0;
    let mut saw_content_length = false;
    let mut transfer_encoded = false;
    for line in lines.filter(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').context("malformed preview header")?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("host") {
            anyhow::ensure!(host.is_none(), "duplicate preview host");
            host = Some(value);
        } else if name.eq_ignore_ascii_case("origin") {
            anyhow::ensure!(origin.is_none(), "duplicate preview origin");
            origin = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("sec-websocket-protocol") {
            embedded::parse_protocol_token(value, &mut protocol_token)?;
        } else if name.eq_ignore_ascii_case("cookie") {
            for value in value
                .split(';')
                .map(str::trim)
                .filter_map(|pair| pair.strip_prefix(&format!("{PREVIEW_COOKIE}=")))
            {
                anyhow::ensure!(cookie.is_none(), "duplicate preview session cookie");
                anyhow::ensure!(!value.is_empty(), "empty preview session cookie");
                cookie = Some(value.to_string());
            }
        } else if name.eq_ignore_ascii_case("upgrade") && value.eq_ignore_ascii_case("websocket") {
            websocket = true;
        } else if name.eq_ignore_ascii_case("content-length") {
            anyhow::ensure!(!saw_content_length, "duplicate preview content length");
            saw_content_length = true;
            content_length = value.parse()?;
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            transfer_encoded = true;
        }
    }
    let authority: http::uri::Authority = host.context("preview host missing")?.parse()?;
    let port = authority.port_u16().context("preview host port missing")?;
    let label = authority
        .host()
        .strip_suffix(".localhost")
        .filter(|label| safe_dns_label(label))
        .context("invalid preview origin")?
        .to_string();
    anyhow::ensure!(port != 0, "invalid preview origin port");
    Ok(Head {
        method,
        path,
        label,
        port,
        cookie,
        origin,
        protocol_token,
        websocket,
        transfer_encoded,
        header_bytes: bytes.len(),
        content_length,
    })
}

/// One bounded JSON call to the service; a failure is the response to give.
pub(crate) async fn service_json<T: serde::de::DeserializeOwned>(
    state: &AppState,
    method: http::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<T, Response> {
    // The service authenticates these gateway-owned calls separately from the
    // browser's scoped preview session.
    let mut authorization = http::HeaderValue::from_str(&format!("Bearer {}", state.token))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    authorization.set_sensitive(true);
    let request = Request::builder()
        .method(method)
        .uri(format!("http://localhost{path}"))
        .header(http::header::AUTHORIZATION, authorization);
    let request = match body {
        Some(body) => {
            let bytes = serde_json::to_vec(&body).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
            request
                .header(http::header::CONTENT_TYPE, "application/json")
                .body(Body::from(bytes))
        }
        None => request.body(Body::empty()),
    }
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    let response = state
        .service_client
        .request(request)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY.into_response())?;
    let status = response.status();
    let body = http_body_util::Limited::new(response.into_body(), SERVICE_RESPONSE_BYTES)
        .collect()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY.into_response())?
        .to_bytes();
    if !status.is_success() {
        return Err((status, Body::from(body)).into_response());
    }
    serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_GATEWAY.into_response())
}

pub(crate) fn safe_id(value: &str) -> bool {
    capsem_api::validate_name("VM id", value).is_ok()
}

fn safe_dns_label(value: &str) -> bool {
    value.len() <= 63
        && safe_id(value)
        && !value.contains('_')
        && value.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && value.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
}

#[cfg(test)]
mod tests;
