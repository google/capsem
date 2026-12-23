//! A scoped credential request uses the same review as an environment fork.
use super::*;
use crate::credential_routes::reservations::{self, PendingCredential};
use capsem_api::requests::{RequestApplicationState, RequestState};
use capsem_api::{
    CredentialAccessRequest, CredentialAccessResponse, CredentialHttpBinding, CredentialInventoryResponse,
    HttpCredentialPlacement,
};
use capsem_credentials::{CredentialStore, HttpCredentialBinding, HttpCredentialMetadata};

pub(crate) async fn list(
    actor: AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Result<Json<CredentialInventoryResponse>, AppError> {
    let operation = AgentOperation::Inspect;
    let owner = actor.session_owner(&state, &id, operation)?;
    let live = bound_revision(&state, &owner, |binding| &binding.live_policy).map_err(mutation_error)?;
    let snapshot = state
        .environments
        .load_revision(&live.environment_id, &live.revision_id)
        .await
        .map_err(EnvironmentMutationError::Publication)
        .map_err(mutation_error)?;
    let approved = crate::environment_launch::binding_ids(&snapshot.specification, &id).map_err(unavailable)?;
    let inventory = crate::credential_routes::inventory(&state, Some(approved)).await?;
    actor.check_session(&state, &owner, operation)?;
    if bound_revision(&state, &owner, |binding| &binding.live_policy).map_err(mutation_error)? != live {
        return Err(mutation_error(EnvironmentMutationError::Conflict));
    }
    Ok(Json(inventory))
}

pub(crate) async fn request_access(
    mut actor: AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(input): Json<CredentialAccessRequest>,
) -> Result<Json<CredentialAccessResponse>, AppError> {
    let access = actor.agent_grant().ok_or_else(denied)?.id();
    if !actor.bind_session(&state, &id, AgentOperation::Propose) {
        return Err(denied());
    }
    // A submitted review must be remembered even if its HTTP caller disconnects.
    tokio::spawn(request_access_owned(state, actor, id, input, access))
        .await
        .map_err(|_| mutation_error(EnvironmentMutationError::WorkerFailed))?
}

async fn request_access_owned(
    state: Arc<ServiceState>,
    actor: AuthenticatedActor,
    id: String,
    input: CredentialAccessRequest,
    access: uuid::Uuid,
) -> Result<Json<CredentialAccessResponse>, AppError> {
    let owner = actor.session_owner(&state, &id, AgentOperation::Propose)?;
    let generation = owner.generation();
    let live = bound_revision(&state, &owner, |binding| &binding.live_policy).map_err(mutation_error)?;
    let snapshot = state
        .environments
        .load_revision(&live.environment_id, &live.revision_id)
        .await
        .map_err(EnvironmentMutationError::Publication)
        .map_err(mutation_error)?;
    let approved = crate::environment_launch::binding_ids(&snapshot.specification, &id).map_err(unavailable)?;
    let (metadata, pending) = select(&state, &owner, input, &approved).await?;
    let binding_id = metadata.id;
    let active_binding = approved.contains(&binding_id);
    let reference = state
        .off_worker(move |_| CredentialStore::global().http_reference(binding_id, &approved))
        .await?
        .map_err(unavailable)?;
    actor.check_session(&state, &owner, AgentOperation::Propose)?;
    if bound_revision(&state, &owner, |binding| &binding.live_policy).map_err(mutation_error)? != live {
        return Err(mutation_error(EnvironmentMutationError::Conflict));
    }
    if let Some(credential_ref) = reference {
        return Ok(Json(CredentialAccessResponse::Granted {
            binding: CredentialHttpBinding {
                origin: metadata.origin,
                placement: metadata.placement,
            },
            credential_ref,
        }));
    }

    // A live policy can outlast a revoked or memory-only credential.
    // Its historical approval cannot supply the missing material.
    if active_binding {
        return Err(AppError::new(
            StatusCode::NOT_FOUND,
            "credential binding unavailable".into(),
        ));
    }

    let review = match pending {
        Some(pending) => pending,
        None => reservations::track_registered(&state, &owner, &metadata)?,
    };
    let mut review_id = review.review_id.lock().await;
    let mut finished = None;
    if let Some(review_id) = review_id.as_ref() {
        let request = coordinator(&state)
            .observe_request(review_id.clone())
            .await
            .map_err(mutation_error)?;
        actor.check_session(&state, &owner, AgentOperation::Propose)?;
        if !ended_without_access(&request) {
            return Ok(Json(CredentialAccessResponse::Review {
                request: Box::new(request),
            }));
        }
        finished = Some(uuid::Uuid::parse_str(review_id).map_err(unavailable)?);
    }

    let base = bound_base(&state, &owner).map_err(mutation_error)?;
    let base_id = uuid::Uuid::parse_str(&base.revision_id).map_err(unavailable)?;
    let desired = if live == base {
        snapshot
    } else {
        state
            .environments
            .load_revision(&base.environment_id, &base.revision_id)
            .await
            .map_err(EnvironmentMutationError::Publication)
            .map_err(mutation_error)?
    };
    let desired_ids = crate::environment_launch::binding_ids(&desired.specification, &id).map_err(unavailable)?;
    if desired_ids.contains(&binding_id) {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "credential binding awaits application to this sandbox".into(),
        ));
    }
    let mut specification = desired.specification.into_draft();
    let id_text = binding_id.to_string();
    specification.secrets.retain(|_, binding| binding.binding_id != id_text);
    let key = format!("credential-{binding_id}");
    if specification.secrets.contains_key(&key) {
        return Err(mutation_error(EnvironmentMutationError::Conflict));
    }
    specification.secrets.insert(
        key,
        capsem_config::environment::EnvironmentSecretBinding {
            binding_id: id_text,
            env_name: None,
            sandbox: None,
        },
    );
    scope_inherited_credentials(&mut specification, &owner);
    let (kind, name) = match metadata.placement {
        HttpCredentialPlacement::Header(ref name) => ("header", name),
        HttpCredentialPlacement::Query(ref name) => ("query parameter", name),
    };
    let request = EnvironmentChangeRequest {
        request_id: credential_request_id(access, generation, base_id, binding_id, finished).to_string(),
        base_revision_id: base.revision_id,
        specification,
        reason: format!("Grant credential for {} at {kind} {name}", metadata.origin),
        requesting_sandbox: None,
    };
    let origin = EnvironmentProposalOrigin::delegated(access, id, generation);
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
    let request = Box::new(job.wait().await.map_err(mutation_error)?);
    *review_id = Some(request.request_id.clone());
    drop(review_id);
    Ok(Json(CredentialAccessResponse::Review { request }))
}

async fn select(
    state: &Arc<ServiceState>,
    owner: &OwnerConnection,
    input: CredentialAccessRequest,
    approved: &[uuid::Uuid],
) -> Result<(HttpCredentialMetadata, Option<Arc<PendingCredential>>), AppError> {
    match (input.binding_id, input.binding) {
        (Some(id), None) => {
            let id = crate::credential_routes::parse_binding_id(&id)?;
            if let Some(pending) = reservations::for_owner(state, owner, id) {
                return Ok((pending.metadata(), Some(pending)));
            }
            state
                .off_worker(move |_| CredentialStore::global().http_metadata(id))
                .await?
                .map_err(unavailable)?
                .map(|metadata| (metadata, None))
                .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "credential binding unavailable".into()))
        }
        (None, Some(binding)) => {
            let binding = HttpCredentialBinding::new(&binding.origin, binding.placement)
                .map_err(|error| AppError::new(StatusCode::BAD_REQUEST, error.into()))?;
            let origin = binding.origin();
            let placement = binding.placement().clone();
            let matches = state
                .off_worker(move |_| {
                    CredentialStore::global().http_inventory(None).map(|entries| {
                        entries
                            .into_iter()
                            .filter(|entry| entry.origin == origin && entry.placement == placement)
                            .collect::<Vec<_>>()
                    })
                })
                .await?
                .map_err(unavailable)?;
            let mut live = matches.iter().filter(|entry| approved.contains(&entry.id));
            if let Some(existing) = live.next() {
                if live.next().is_some() {
                    return Err(AppError::new(
                        StatusCode::CONFLICT,
                        "several approved credentials match; select a binding ID".into(),
                    ));
                }
                return Ok((existing.clone(), None));
            }
            // Reuse an existing registration only when there is a single exact match.
            let registered_id = match matches.as_slice() {
                [existing] => Some(existing.id),
                _ => None,
            };
            let pending = reservations::reserve(state, owner, binding, registered_id)?;
            Ok((pending.metadata(), Some(pending)))
        }
        _ => Err(AppError::new(
            StatusCode::BAD_REQUEST,
            "select a binding ID or an exact HTTPS origin and placement".into(),
        )),
    }
}

/// A review that can no longer grant anything, so asking again needs a new one.
fn ended_without_access(request: &EnvironmentMutationResponse) -> bool {
    match request.decision {
        RequestState::Pending => false,
        RequestState::Approved => request.application == RequestApplicationState::Failed,
        RequestState::Denied | RequestState::Cancelled | RequestState::Expired | RequestState::Stale => true,
    }
}

/// Retries of one request share its identity; `finished` names the ended
/// review a fresh request follows.
fn credential_request_id(
    access: uuid::Uuid,
    owner: uuid::Uuid,
    base: uuid::Uuid,
    binding: uuid::Uuid,
    finished: Option<uuid::Uuid>,
) -> uuid::Uuid {
    let mut hasher = capsem_crypto::blake3::Hasher::new();
    hasher.update(b"capsem credential access request v1");
    for component in [access, owner, base, binding].into_iter().chain(finished) {
        hasher.update(component.as_bytes());
    }
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
    uuid::Builder::from_random_bytes(bytes).into_uuid()
}
