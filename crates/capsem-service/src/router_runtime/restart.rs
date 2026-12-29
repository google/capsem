//! Restart only a managed, idle service and acknowledge before draining it.

use super::*;

pub(super) async fn handle_restart(
    _actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
) -> Result<(StatusCode, Json<api::RestartResponse>), AppError> {
    let _update = state
        .update_lock
        .try_lock()
        .map_err(|_| AppError::new(StatusCode::CONFLICT, "an update is in progress".to_string()))?;
    let manager = capsem_service::management::managed_service().await;
    accept_restart(&state, manager).await
}

pub(crate) async fn accept_restart(
    state: &Arc<ServiceState>,
    manager: Option<api::ServiceManager>,
) -> Result<(StatusCode, Json<api::RestartResponse>), AppError> {
    let manager = manager.ok_or_else(|| {
        AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "restart requires a launchd or systemd service configured to restart clean exits".to_string(),
        )
    })?;
    if state.retirements.has_interrupted() {
        state
            .off_worker(|state| state.reconcile_interrupted_retirements())
            .await?;
    }
    state
        .lifecycle
        .begin_restart(|| !state.instances.lock().unwrap().is_empty() || state.retirements.has_live())
        .map_err(|error| AppError::new(StatusCode::CONFLICT, error.to_string()))?;
    state.update_restart.notify_one();
    Ok((
        StatusCode::ACCEPTED,
        Json(api::RestartResponse {
            status: api::RestartStatus::Accepted,
            manager,
            authentication: api::RestartAuthentication::NewTokenRequired,
        }),
    ))
}
