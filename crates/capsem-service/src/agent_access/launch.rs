//! A delegate launches only the current revision of an environment its grant
//! names, with nothing in the request that could change what that revision
//! allows. Ownership comes from the authenticated grant.
use super::*;
use capsem_api::{environments::EnvironmentRevisionReference, AgentOperation, ProvisionRequest, RunRequest};
use capsem_core::agent_access::LaunchReservation;

fn refused(message: String) -> AppError {
    AppError::new(StatusCode::FORBIDDEN, message).with_code(capsem_service::errors::ErrorCode::ScopeDenied)
}

/// The full destructuring makes a new request field a compile error here until
/// someone decides whether a delegate may set it.
fn create_environment(request: &ProvisionRequest) -> Result<&EnvironmentRevisionReference, AppError> {
    let ProvisionRequest {
        name: _,
        persistent: _,
        environment,
        follow_image_updates,
        attach,
        ram_mb,
        cpus,
        env,
        from,
        expected_source,
        networks,
        container,
        managed,
        labels,
    } = request;
    only_environment(
        environment.as_ref(),
        &[
            ("follow_image_updates", *follow_image_updates),
            ("attach", *attach),
            ("ram_mb", ram_mb.is_some()),
            ("cpus", cpus.is_some()),
            ("env", env.is_some()),
            ("from", from.is_some()),
            ("expected_source", expected_source.is_some()),
            ("networks", !networks.is_empty()),
            ("container", container.is_some()),
            ("managed", managed.is_some()),
            ("labels", labels.is_some()),
        ],
    )
}

fn run_environment(request: &RunRequest) -> Result<&EnvironmentRevisionReference, AppError> {
    let RunRequest {
        command: _,
        timeout_secs: _,
        environment,
        ram_mb,
        cpus,
        env,
    } = request;
    only_environment(
        environment.as_ref(),
        &[
            ("ram_mb", ram_mb.is_some()),
            ("cpus", cpus.is_some()),
            ("env", env.is_some()),
        ],
    )
}

fn only_environment<'a>(
    environment: Option<&'a EnvironmentRevisionReference>,
    overrides: &[(&str, bool)],
) -> Result<&'a EnvironmentRevisionReference, AppError> {
    if let Some((field, _)) = overrides.iter().find(|(_, supplied)| *supplied) {
        return Err(refused(format!("delegated access cannot set `{field}` when launching")));
    }
    environment.ok_or_else(|| refused("delegated access must launch a named environment".into()))
}

fn require_scope(grant: &Grant, environment: &EnvironmentRevisionReference) -> Result<(), AppError> {
    if grant.is_live(|| LeaseClock::now().ok()) && grant.scope().permits_launch(&environment.environment_id) {
        return Ok(());
    }
    Err(refused(
        "delegated launch scope ended or does not cover this environment".into(),
    ))
}

/// An older revision may allow what the operator has since removed.
async fn require_current(state: &ServiceState, environment: &EnvironmentRevisionReference) -> Result<(), AppError> {
    let current = state
        .environments
        .load_current(&environment.environment_id)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "delegated launch could not verify the current revision");
            AppError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "current environment revision unavailable".into(),
            )
        })?;
    if current.revision.revision_id != environment.revision_id {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "delegated access must launch the environment's current revision".into(),
        ));
    }
    Ok(())
}

async fn authorize(
    actor: &AuthenticatedActor,
    state: &ServiceState,
    environment: Result<&EnvironmentRevisionReference, AppError>,
    route: &'static str,
) -> Result<Option<Arc<Grant>>, AppError> {
    let Some(grant) = actor.agent_grant() else {
        actor.require_operator()?;
        return Ok(None);
    };
    let admitted = environment.and_then(|environment| require_scope(grant, environment).map(|()| environment));
    let environment = match admitted {
        Ok(environment) => environment,
        Err(error) => {
            refusals::record_execution(state, actor.evidence().clone(), route).await?;
            return Err(error);
        }
    };
    require_current(state, environment).await?;
    Ok(Some(Arc::clone(grant)))
}

/// `None` is the operator; a delegate gets the grant that will own the VM.
pub(crate) async fn authorize_create(
    actor: &AuthenticatedActor,
    state: &ServiceState,
    request: &ProvisionRequest,
) -> Result<Option<Arc<Grant>>, AppError> {
    authorize(actor, state, create_environment(request), "/vms/create").await
}

pub(crate) async fn authorize_run(
    actor: &AuthenticatedActor,
    state: &ServiceState,
    request: &RunRequest,
) -> Result<Option<Arc<Grant>>, AppError> {
    let environment = run_environment(request).and_then(|environment| {
        // A one-shot run is a launch and a command, so it needs both.
        match actor.agent_grant() {
            Some(grant) if !grant.scope().permits(AgentOperation::Execute) => {
                Err(refused("delegated one-shot commands require execute access".into()))
            }
            _ => Ok(environment),
        }
    });
    authorize(actor, state, environment, "/run").await
}

/// Take ownership of a service-minted ID before its VM can start.
pub(crate) fn reserve(
    state: &ServiceState,
    grant: Option<Arc<Grant>>,
    id: &str,
) -> Result<Option<LaunchReservation>, AppError> {
    let exists = |id: &str| {
        state.instances.lock().unwrap().contains_key(id)
            || crate::vm_lifecycle::find_persistent_entry_by_route_id(state, id).is_some()
    };
    grant
        .map(|grant| grant.reserve_launch(id.to_owned(), exists))
        .transpose()
        .map_err(failure)
}

/// Resolves when delegated authority ends. An operator's never does.
pub(crate) async fn ended(grant: Option<&Grant>) {
    let Some(grant) = grant else {
        return std::future::pending().await;
    };
    tokio::select! {
        () = grant.revoked() => {}
        () = tokio::time::sleep_until(grant.deadline().into()) => {}
    }
}

#[cfg(test)]
mod tests;
