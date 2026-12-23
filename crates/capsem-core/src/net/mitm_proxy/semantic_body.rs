use std::time::Duration;

use bytes::BytesMut;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Bytes};
use tokio::time::Instant;
use tracing::Instrument;

use super::body::ProxyBoxBody;

mod budget;
#[cfg(test)]
mod tests;

pub(super) use budget::Reservation;
pub use budget::SemanticBodyBudget;

/// Largest body one direction may collect, as sent on the wire.
pub(super) const BODY_LIMIT: usize = 16 * 1024 * 1024;
/// Largest collected body after gzip decoding.
pub(super) const DECOMPRESSED_BODY_LIMIT: usize = 32 * 1024 * 1024;

/// How long a collected body may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Deadline {
    /// The complete body must arrive within this time.
    Total(Duration),
    /// The next piece must arrive within this time.
    Idle(Duration),
}

pub(super) const BODY_DEADLINE: Deadline = Deadline::Total(Duration::from_secs(60));
/// An upload collected only to recognize its protocol may be slow, not stalled.
pub(super) const SNIFF_DEADLINE: Deadline = Deadline::Idle(Duration::from_secs(60));
/// A long model turn is valid for as long as the provider keeps sending.
const MODEL_RESPONSE_DEADLINE: Deadline = Deadline::Idle(Duration::from_secs(5 * 60));

pub(super) const fn response_deadline(model_response: bool) -> Deadline {
    if model_response {
        MODEL_RESPONSE_DEADLINE
    } else {
        BODY_DEADLINE
    }
}

/// Most bytes deflate can produce from one input byte.
const MAX_DEFLATE_RATIO: usize = 1032;

/// Carry the actual pre-forwarding decision, never reconstruct a detector
/// result from a truncated or already-redacted telemetry preview.
pub(super) fn record_content_evidence(
    target: &mut Option<Box<crate::security_engine::SecurityEvent>>,
    event: &crate::security_engine::SecurityEvent,
) {
    let own = |id: &str| matches!(id, "pii_filter" | "secret_exfiltration" | "utf8_guard");
    let executions: Vec<_> = event
        .plugin_executions
        .iter()
        .filter(|e| own(&e.plugin_id))
        .cloned()
        .collect();
    if executions.is_empty() {
        return;
    }
    let target = target.get_or_insert_with(|| {
        Box::new(crate::security_engine::SecurityEvent::new(
            crate::security_engine::RuntimeSecurityEventType::HttpRequest,
        ))
    });
    for execution in executions {
        if let Some(previous) = target
            .plugin_executions
            .iter_mut()
            .find(|previous| previous.plugin_id == execution.plugin_id && previous.stage == execution.stage)
        {
            // One HTTP exchange can inspect both directions. Preserve a later
            // response match even when the request-side inspection was clean.
            previous.applied |= execution.applied;
            previous.duration_us = previous.duration_us.saturating_add(execution.duration_us);
        } else {
            target.plugin_executions.push(execution);
        }
    }
    target.detections.extend(
        event
            .detections
            .iter()
            .filter(|d| d.plugin_id.as_deref().is_some_and(own))
            .cloned(),
    );
    target.request_decision(event.decision.effective);
}

pub(super) fn has_content_match(event: Option<&crate::security_engine::SecurityEvent>) -> bool {
    event.is_some_and(|event| !event.detections.is_empty())
}

pub(super) fn inspection_enabled(snapshot: &crate::net::proxy_engine::ProxyPolicySnapshot, inbound: bool) -> bool {
    let direction = if inbound {
        crate::environment::PluginDirection::Inbound
    } else {
        crate::environment::PluginDirection::Outbound
    };
    ["pii_filter", "secret_exfiltration"].into_iter().any(|id| {
        (id != "secret_exfiltration" || !inbound)
            && snapshot
                .plugins()
                .configuration(id, direction)
                .is_some_and(|config| config.mode != capsem_config::SecurityPluginMode::Disable)
    })
}

pub(super) fn utf8_enabled(
    snapshot: &crate::net::proxy_engine::ProxyPolicySnapshot,
    inbound: bool,
    headers: &http::HeaderMap,
) -> bool {
    let direction = if inbound {
        crate::environment::PluginDirection::Inbound
    } else {
        crate::environment::PluginDirection::Outbound
    };
    let enabled = snapshot
        .plugins()
        .configuration("utf8_guard", direction)
        .is_some_and(|config| config.mode != capsem_config::SecurityPluginMode::Disable);
    if !enabled {
        return false;
    }
    let Some(media_type) = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
    else {
        return true;
    };
    let media_type = media_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    media_type.starts_with("text/")
        || matches!(
            media_type.as_str(),
            "application/json" | "application/xml" | "application/javascript" | "application/x-www-form-urlencoded"
        )
        || media_type.ends_with("+json")
        || media_type.ends_with("+xml")
}

/// Body-inspection plugins are text-only. Unsupported encodings and invalid
/// UTF-8 fail closed, rather than scanning a lossy/truncated preview. Gzip is
/// decoded by the existing capped codec off the proxy's I/O thread.
pub(super) async fn inspection_body(
    body: Bytes,
    headers: &http::HeaderMap,
    require_utf8: bool,
    reservation: &mut Reservation,
) -> anyhow::Result<Bytes> {
    let encodings: Vec<_> = headers.get_all(http::header::CONTENT_ENCODING).iter().collect();
    let gzip = match encodings.as_slice() {
        [] => false,
        [value] if value.as_bytes().eq_ignore_ascii_case(b"identity") => false,
        [value] if value.as_bytes().eq_ignore_ascii_case(b"gzip") => true,
        _ => anyhow::bail!("content inspection refuses unsupported content encoding"),
    };
    let body = decode_gzip(body, gzip, reservation).await?;
    if require_utf8 {
        std::str::from_utf8(&body).map_err(|_| anyhow::anyhow!("content inspection refuses non-UTF-8 body"))?;
    }
    Ok(body)
}

pub(super) fn replay_headers(headers: &mut http::HeaderMap, length: usize) {
    headers.remove(http::header::CONTENT_ENCODING);
    headers.remove(http::header::TRANSFER_ENCODING);
    headers.insert(
        http::header::CONTENT_LENGTH,
        http::HeaderValue::from_str(&length.to_string()).expect("bounded body length"),
    );
}

pub(super) enum UpstreamRequestBody {
    Replayable(Bytes),
    Streaming(ProxyBoxBody),
}

impl UpstreamRequestBody {
    pub(super) fn into_body(self) -> ProxyBoxBody {
        match self {
            Self::Replayable(body) => Full::new(body)
                .map_err(|never| -> anyhow::Error { match never {} })
                .boxed(),
            Self::Streaming(body) => body,
        }
    }
}

/// Read a complete body, charging each piece before asking for the next one.
/// Returns with the body charged for the policy decision that follows.
pub(super) async fn collect<B>(
    body: B,
    limit: usize,
    deadline: Deadline,
    reservation: &mut Reservation,
    span: tracing::Span,
) -> Result<Bytes, String>
where
    B: Body<Data = Bytes> + Send + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    async {
        // Admission precedes the first read, so an exhausted budget leaves
        // the sender's bytes in its socket.
        reservation.hold(1).await.map_err(|error| error.to_string())?;
        let mut body = std::pin::pin!(http_body_util::Limited::new(body, limit));
        let (Deadline::Total(allowed) | Deadline::Idle(allowed)) = deadline;
        let mut expires = Instant::now() + allowed;
        // A body that arrives in one piece is forwarded without a copy.
        let mut only = Bytes::new();
        let mut joined = BytesMut::new();
        while let Some(frame) = tokio::time::timeout_at(expires, body.frame())
            .await
            .map_err(|_| format!("body collection deadline has elapsed ({deadline:?})"))?
        {
            let Ok(data) = frame.map_err(|error| error.to_string())?.into_data() else {
                continue;
            };
            let received = only.len() + joined.len() + data.len();
            // The joined buffer grows by doubling, so up to half of it is spare.
            reservation
                .hold(received * 2)
                .await
                .map_err(|error| error.to_string())?;
            if only.is_empty() && joined.is_empty() {
                only = data;
            } else {
                joined.extend_from_slice(&std::mem::take(&mut only));
                joined.extend_from_slice(&data);
            }
            if matches!(deadline, Deadline::Idle(_)) {
                expires = Instant::now() + allowed;
            }
        }
        let body = if joined.is_empty() { only } else { joined.freeze() };
        reservation.judge(body.len()).await.map_err(|error| error.to_string())?;
        Ok(body)
    }
    .instrument(span)
    .await
}

/// Decode a collected body off the proxy's I/O thread. A small compressed body
/// can expand into a much larger policy event, so the worst case is charged
/// first and the exact size once it is known.
pub(super) async fn decode_gzip(body: Bytes, is_gzip: bool, reservation: &mut Reservation) -> anyhow::Result<Bytes> {
    if !is_gzip {
        return Ok(body);
    }
    let largest = body
        .len()
        .saturating_mul(MAX_DEFLATE_RATIO)
        .min(DECOMPRESSED_BODY_LIMIT);
    reservation.hold(body.len() + largest).await?;
    let decoded = tokio::task::spawn_blocking(move || {
        crate::net::decompress::decompress_gzip_capped(&body, DECOMPRESSED_BODY_LIMIT)
    })
    .await??;
    reservation.judge(decoded.len()).await?;
    Ok(Bytes::from(decoded))
}
