//! One event feed per authenticated gateway epoch, on the sealed HTTP seat.

use super::GatewayChannel;
use crate::ledger_worker::LedgerDenial;
use crate::{caller_auth::AuthenticatedActor, AppError, ServiceState};
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{header, StatusCode},
    response::Response,
    routing::get,
    Router,
};
use capsem_core::security_engine::approval::ApprovalBinding;
use capsem_proto::gateway_grant::events::{SessionEvent, CONTENT_TYPE, PATH};
use std::{convert::Infallible, sync::Arc};
use tokio::sync::{broadcast, Semaphore};

#[derive(Clone)]
struct Feed {
    service: Arc<ServiceState>,
    seat: Arc<Semaphore>,
}

struct Subscription {
    changes: broadcast::Receiver<ApprovalBinding>,
    denials: broadcast::Receiver<LedgerDenial>,
    environment_requests: broadcast::Receiver<uuid::Uuid>,
    channel: GatewayChannel,
    service: Arc<ServiceState>,
    _seat: tokio::sync::OwnedSemaphorePermit,
}

pub(crate) fn event_routes(service: Arc<ServiceState>) -> Router {
    Router::new()
        .route(PATH, get(subscribe))
        .route_layer(axum::middleware::from_fn_with_state(
            Arc::clone(&service),
            crate::service_peer::restrict_owner_routes,
        ))
        .with_state(Feed {
            service,
            seat: Arc::new(Semaphore::new(1)),
        })
}

async fn subscribe(
    channel: GatewayChannel,
    actor: AuthenticatedActor,
    State(Feed { service, seat }): State<Feed>,
) -> Result<Response, AppError> {
    actor.require_operator()?;
    let mut response = Response::new(Body::from_stream(futures::stream::unfold(
        Subscription {
            _seat: seat
                .try_acquire_owned()
                .map_err(|_| AppError::new(StatusCode::CONFLICT, "gateway event feed already open".into()))?,
            changes: service.approvals.broker.subscribe_queue_changes(),
            denials: service.ledger_workers.subscribe_denials(),
            environment_requests: service.approvals.subscribe_environment_requests(),
            channel,
            service,
        },
        next_event,
    )));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, header::HeaderValue::from_static(CONTENT_TYPE));
    Ok(response)
}

async fn next_event(mut subscription: Subscription) -> Option<(Result<Bytes, Infallible>, Subscription)> {
    loop {
        let event = tokio::select! {
            biased;
            () = subscription.channel.revoked() => return None,
            // End a lossy feed so the gateway can invalidate its subscribers.
            changed = subscription.changes.recv() => approval_event(&subscription.service, &changed.ok()?),
            denied = subscription.denials.recv() => denial_event(&subscription.service, &denied.ok()?),
            changed = subscription.environment_requests.recv() => Some(SessionEvent::EnvironmentRequestsChanged(*changed.ok()?.as_bytes())),
        };
        if let Some(event) = event {
            return Some((Ok(Bytes::from_owner(event.encode())), subscription));
        }
    }
}

fn approval_event(service: &ServiceState, binding: &ApprovalBinding) -> Option<SessionEvent> {
    let id = uuid::Uuid::parse_str(&binding.session_id).ok()?;
    if id.is_nil() || id.to_string() != binding.session_id {
        return None;
    }
    let instances = service.instances.lock().unwrap();
    let instance = instances.get(&binding.session_id)?;
    let admitted = instance.generation == binding.generation && !instance.authority.grant().is_revoked();
    drop(instances);
    admitted.then_some(SessionEvent::ApprovalPending(*id.as_bytes()))
}

fn denial_event(service: &ServiceState, denied: &LedgerDenial) -> Option<SessionEvent> {
    let id = uuid::Uuid::parse_str(&denied.session_id).ok()?;
    if id.is_nil() || id.to_string() != denied.session_id.as_ref() {
        return None;
    }
    let instances = service.instances.lock().unwrap();
    let instance = instances.get(denied.session_id.as_ref())?;
    let admitted = denied.owns_session_directory(&instance.session_dir) && !instance.authority.grant().is_revoked();
    drop(instances);
    admitted.then_some(SessionEvent::RequestDenied(*id.as_bytes()))
}

#[cfg(test)]
mod tests;
