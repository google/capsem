//! Delegate proposal authority to one authenticated, acknowledged VM owner.
use super::*;
use crate::{caller_auth::session::denied, owner_connection::OwnerConnection};
use capsem_api::environments::EnvironmentChangeRequest;
use capsem_api::environments::EnvironmentRevisionReference;
use capsem_service::environment_revisions::EnvironmentProposalOrigin;
pub(crate) mod credentials;

pub(crate) fn permits_submit(actor: &AuthenticatedActor) -> bool {
    actor
        .agent_grant()
        .is_some_and(|grant| grant.authorizes_operation(AgentOperation::Propose, || LeaseClock::now().ok()))
}

pub(super) async fn submit_create(
    mut actor: AuthenticatedActor,
    state: Arc<ServiceState>,
    mut request: EnvironmentCreateRequest,
) -> Result<EnvironmentMutationResponse, AppError> {
    if !request.specification.secrets.is_empty() {
        return Err(credential_proposal_required());
    }
    let target = request.requesting_sandbox.take().ok_or_else(denied)?;
    if !actor.bind_session(&state, &target.session_id, AgentOperation::Propose) {
        return Err(denied());
    }
    let owner = actor.session_owner(&state, &target.session_id, AgentOperation::Propose)?;
    if owner.generation().to_string() != target.generation {
        return Err(denied());
    }
    let base = bound_base(&state, &owner).map_err(mutation_error)?;
    let access = actor.agent_grant().ok_or_else(denied)?.id();
    let origin = EnvironmentProposalOrigin::delegated(access, target.session_id, owner.generation());
    let coordinator = Arc::new(coordinator(&state));
    let job = coordinator
        .submit_creation_proposal(request, base, origin, sources::Sources(state.clone()), move |base| {
            authorize(&actor, &state, &owner, base)
        })
        .map_err(mutation_error)?;
    job.wait().await.map_err(mutation_error)
}

pub(super) async fn submit(
    mut actor: AuthenticatedActor,
    state: Arc<ServiceState>,
    environment_id: String,
    mut request: EnvironmentChangeRequest,
) -> Result<EnvironmentMutationResponse, AppError> {
    let base = EnvironmentRevisionReference {
        environment_id,
        revision_id: request.base_revision_id.clone(),
    };
    base.validate()
        .map_err(|error| AppError::new(StatusCode::BAD_REQUEST, error.into()))?;
    if request.requesting_sandbox.is_some() {
        return Err(mutation_error(EnvironmentMutationError::InvalidIntent));
    }
    let grant = actor.agent_grant().ok_or_else(denied)?;
    let access_id = grant.id();
    let session = {
        let instances = state.instances.lock().unwrap();
        let mut eligible =
            instances.values().filter(|instance| {
                instance.environment.as_ref().is_some_and(|binding| {
                    binding.acknowledged && binding.desired.environment_id == base.environment_id
                }) && grant.authorizes_session(
                    AgentOperation::Propose,
                    &instance.id,
                    &instance.generation.to_string(),
                    || LeaseClock::now().ok(),
                )
            });
        let only = match (eligible.next(), eligible.next()) {
            (Some(only), None) => Some(only.id.clone()),
            _ => None,
        };
        drop(instances);
        only.ok_or_else(denied)?
    };
    if !actor.bind_session(&state, &session, AgentOperation::Propose) {
        return Err(denied());
    }
    let owner = actor.session_owner(&state, &session, AgentOperation::Propose)?;
    if !request.specification.secrets.is_empty() {
        authorize(&actor, &state, &owner, &base).map_err(mutation_error)?;
        let original = state
            .environments
            .load_revision(&base.environment_id, &base.revision_id)
            .await
            .map_err(EnvironmentMutationError::Publication)
            .map_err(mutation_error)?;
        authorize(&actor, &state, &owner, &base).map_err(mutation_error)?;
        if request
            .specification
            .secrets
            .iter()
            .any(|(name, binding)| original.specification.secrets.get(name) != Some(binding))
        {
            return Err(credential_proposal_required());
        }
        scope_inherited_credentials(&mut request.specification, &owner);
    }
    let origin = EnvironmentProposalOrigin::delegated(access_id, session, owner.generation());
    let coordinator = Arc::new(coordinator(&state));
    let job = coordinator
        .submit_proposal(
            base.environment_id,
            request,
            origin,
            sources::Sources(state.clone()),
            move |base| authorize(&actor, &state, &owner, base),
        )
        .map_err(mutation_error)?;
    job.wait().await.map_err(mutation_error)
}

fn credential_proposal_required() -> AppError {
    AppError::new(
        StatusCode::FORBIDDEN,
        "request new credential access for the running sandbox".into(),
    )
}

/// Carry shared bindings into the fork for the requesting sandbox alone.
fn scope_inherited_credentials(
    specification: &mut capsem_config::environment::EnvironmentDraft,
    owner: &OwnerConnection,
) {
    for binding in specification.secrets.values_mut() {
        binding
            .sandbox
            .get_or_insert_with(|| capsem_config::environment::EnvironmentSecretSandbox {
                session_id: owner.id().to_owned(),
                generation: owner.generation().to_string(),
            });
    }
}

fn authorize(
    actor: &AuthenticatedActor,
    state: &ServiceState,
    owner: &OwnerConnection,
    base: &EnvironmentRevisionReference,
) -> Result<(), EnvironmentMutationError> {
    use EnvironmentMutationError::{Conflict, Refused};
    actor
        .check_session(state, owner, AgentOperation::Propose)
        .map_err(|_| Refused)?;
    let current = bound_base(state, owner)?;
    if current.environment_id != base.environment_id {
        return Err(Refused);
    }
    if current.revision_id != base.revision_id {
        return Err(Conflict);
    }
    Ok(())
}

fn bound_base(
    state: &ServiceState,
    owner: &OwnerConnection,
) -> Result<EnvironmentRevisionReference, EnvironmentMutationError> {
    bound_revision(state, owner, |binding| &binding.desired)
}

/// Approved definition digests the sandbox's live policy enforces for a server.
pub(crate) async fn live_tool_pins(
    state: &ServiceState,
    owner: &OwnerConnection,
    server: &str,
) -> Result<std::collections::BTreeMap<String, String>, AppError> {
    // A sandbox without an acknowledged environment enforces no pins.
    let Ok(live) = bound_revision(state, owner, |binding| &binding.live_policy) else {
        return Ok(Default::default());
    };
    let mut revision = state
        .environments
        .load_revision(&live.environment_id, &live.revision_id)
        .await
        .map_err(EnvironmentMutationError::Publication)
        .map_err(mutation_error)?;
    let permissions = revision.specification.mcps.permissions.remove(server);
    Ok(permissions.map(|permissions| permissions.tool_pins).unwrap_or_default())
}

fn bound_revision(
    state: &ServiceState,
    owner: &OwnerConnection,
    revision: impl FnOnce(
        &crate::environment_launch::EnvironmentBinding,
    ) -> &capsem_logger::events::EnvironmentRevisionParent,
) -> Result<EnvironmentRevisionReference, EnvironmentMutationError> {
    use EnvironmentMutationError::Refused;
    let instances = state.instances.lock().unwrap();
    let instance = instances
        .get(owner.id())
        .filter(|instance| instance.generation == owner.generation())
        .ok_or(Refused)?;
    let binding = instance
        .environment
        .as_ref()
        .filter(|binding| binding.acknowledged)
        .ok_or(Refused)?;
    let revision = revision(binding);
    let base = EnvironmentRevisionReference {
        environment_id: revision.environment_id.clone(),
        revision_id: revision.revision_id.clone(),
    };
    drop(instances);
    Ok(base)
}
