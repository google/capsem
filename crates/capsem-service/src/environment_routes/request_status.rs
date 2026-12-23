//! The outcome of one request, without its archived review content.
use super::*;

pub(crate) fn permits_read(actor: &AuthenticatedActor) -> bool {
    actor
        .agent_grant()
        .is_some_and(|grant| grant.authorizes_operation(AgentOperation::Propose, || LeaseClock::now().ok()))
}

/// A delegate learns only about requests its own grant made. One made by
/// anyone else, or by nobody, gets the same refusal.
pub(crate) async fn status(
    actor: AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Result<Json<EnvironmentMutationResponse>, AppError> {
    let delegated = actor.agent_grant().is_some();
    if delegated && !permits_read(&actor) {
        return Err(crate::caller_auth::session::denied());
    }
    if !delegated {
        actor.require_operator()?;
    }
    capsem_api::validate_managed_request_id(&id)
        .map_err(|message| AppError::new(StatusCode::BAD_REQUEST, message.into()))?;
    let missing = |error| match error {
        EnvironmentMutationError::NotFound if delegated => crate::caller_auth::session::denied(),
        EnvironmentMutationError::NotFound => AppError::new(StatusCode::NOT_FOUND, "request not found".into()),
        error => mutation_error(error),
    };
    if delegated {
        let review = state.environments.review_request(&id).await.map_err(missing)?;
        if review.summary.actor != actor.evidence().ledger_id() {
            return Err(crate::caller_auth::session::denied());
        }
    }
    let status = coordinator(&state).request_status(id).await.map_err(missing)?;
    if delegated && !permits_read(&actor) {
        return Err(crate::caller_auth::session::denied());
    }
    Ok(Json(status))
}
