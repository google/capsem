use super::*;

pub(crate) async fn handle_provision(
    actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    payload: Result<Json<ProvisionRequest>, axum::extract::rejection::JsonRejection>,
) -> axum::response::Response {
    let Json(payload) = match payload {
        Ok(payload) => payload,
        Err(_) => return crate::managed_routes::ManagedError::invalid().into_response(),
    };
    let delegate = match crate::agent_access::launch::authorize_create(&actor, &state, &payload).await {
        Ok(delegate) => delegate,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = payload.validate_environment() {
        return AppError::new(StatusCode::BAD_REQUEST, error.into()).into_response();
    }
    if let Err(error) = refuse_dropped_env(payload.env.as_ref()) {
        return error.into_response();
    }
    if let Err(error) = state.lifecycle.check_accepting_launches() {
        return AppError::new(StatusCode::CONFLICT, error.to_string()).into_response();
    }
    if let Some(reference) = &payload.environment {
        if let Err(error) = crate::environment_launch::validate_selection(&state, reference, payload.attach).await {
            return error.into_response();
        }
    }
    // Fail a stale public plan before allocating a managed ownership ticket.
    // The producer compares it again under selection exclusion before effects.
    if let (Some(source), Some(expected)) = (&payload.from, &payload.expected_source) {
        let source = source.clone();
        let expected = expected.clone();
        match state
            .off_worker(move |state| {
                state.verify_lifecycle_selection(&source, capsem_api::VmLifecycleIntent::Clone, &expected)
            })
            .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) | Err(error) => return error.into_response(),
        }
    }
    if payload.managed.is_some() {
        return crate::managed_routes::create(state, payload).await.into_response();
    }
    match tokio::spawn(provision(state, payload, delegate)).await {
        Ok(result) => result.into_response(),
        Err(error) => {
            AppError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("provision task: {error}")).into_response()
        }
    }
}

/// Refuse a variable the guest would drop, instead of starting without it.
pub(crate) fn refuse_dropped_env(env: Option<&HashMap<String, String>>) -> Result<(), AppError> {
    env.map_or(Ok(()), capsem_proto::validate_request_env)
        .map_err(|error| AppError::new(StatusCode::BAD_REQUEST, error.to_string()))
}

async fn provision(
    state: Arc<ServiceState>,
    mut payload: ProvisionRequest,
    delegate: Option<Arc<capsem_core::agent_access::Grant>>,
) -> Result<Json<ProvisionResponse>, AppError> {
    validate_vm_labels(payload.labels.as_ref()).map_err(|e| AppError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let labels = non_empty_labels(payload.labels.clone());
    if let Some(reason) = state.off_worker(|state| vm_asset_block_reason(&state)).await? {
        return Err(AppError::new(StatusCode::PRECONDITION_FAILED, reason));
    }

    let existing = state.off_worker(|state| existing_session_names(&state)).await?;
    let name = payload
        .name
        .clone()
        .unwrap_or_else(|| generate_session_name(existing.iter().map(|s| s.as_str())));
    let persistent = payload.persistent || payload.name.is_some() || payload.from.is_some();
    if existing.iter().any(|existing| existing == &name) {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            format!("persistent VM \"{}\" already exists", name),
        ));
    }
    let id = new_persistent_vm_id();
    let ownership = crate::agent_access::launch::reserve(&state, delegate, &id)?;
    let networks = network_routes::resolve_network_names(&*state.networks.lock().await, &payload.networks)?;
    if let Some(base) = payload.environment.take_if(|_| payload.follow_image_updates) {
        payload.environment = Some(automatic_image_selection(&state, base).await?);
    }
    let _launch = state
        .lifecycle
        .admit()
        .map_err(|e| AppError::new(StatusCode::CONFLICT, e.to_string()))?;

    let resources = vm_resources(payload.ram_mb, payload.cpus);
    let ram_mb = resources.ram_mb;
    let cpus = resources.cpus;
    let scratch_disk_size_gb = resources.scratch_disk_size_gb;

    // Retry budget for the launchd-cleanup transient. Failed attempts
    // fast-fail in ~500ms (capsem-process spawn -> validateWithError
    // crash -> child-exit handler -> instances-map removal observable
    // here), so 8s covers ~5-8 attempts including backoff. Successful
    // attempts return on the first poll iteration regardless of timeout.
    // Backoff lets launchd tick at least one PETRIFIED-cleanup entry
    // (9s wall-clock per entry) between retries; under a real cascade
    // the second attempt usually lands once one entry has drained.
    let opts = capsem_foundation::poll::PollOpts {
        label: "provision-launchd-drain",
        timeout: std::time::Duration::from_secs(8),
        initial_delay: std::time::Duration::from_millis(200),
        max_delay: std::time::Duration::from_millis(500),
    };

    let id_for_loop = id.clone();
    let attempt_num = std::sync::atomic::AtomicU32::new(0);
    let result = capsem_foundation::poll::poll_until(opts, || {
        let state = Arc::clone(&state);
        let id = id_for_loop.clone();
        let name = name.clone();
        let payload_env = capsem_core::container::session_env(payload.env.clone(), payload.container.is_some());
        let environment =
            payload
                .environment
                .clone()
                .map(|reference| capsem_logger::events::EnvironmentRevisionParent {
                    environment_id: reference.environment_id,
                    revision_id: reference.revision_id,
                });
        let payload_labels = labels.clone();
        let payload_from = payload.from.clone().map(|source| crate::CloneFrom {
            source,
            expected: payload.expected_source.clone(),
            cancel: None,
            replace_image: payload.container.is_some(),
            locked_source_ids: None,
        });
        let payload_persistent = persistent;
        let attempt = attempt_num.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        async move {
            // Before retry attempts (>1), clear any state the prior
            // failed attempt left behind so provision_sandbox does not
            // reject with "already exists". The child-exit handler has
            // already done its own cleanup (instances.remove +
            // preserve_failed_session_dir) by the time we observe
            // crash-before-ready; we only need to undo registration of
            // the persistent entry.
            if attempt > 1 {
                let stale_name = name.clone();
                let _ = state
                    .off_worker(move |state| {
                        let _ = state.persistent_registry.lock().unwrap().unregister(&stale_name);
                    })
                    .await;
                let generation = {
                    state
                        .instances
                        .lock()
                        .unwrap()
                        .get(&id)
                        .map(|instance| instance.generation)
                };
                if let Some(generation) = generation {
                    state.evict_instance(&id, generation);
                }
                warn!(id, attempt, "retrying provision after launchd-cleanup transient");
            }

            let outcome = provision_attempt(
                &state,
                &id,
                &name,
                ram_mb,
                cpus,
                scratch_disk_size_gb,
                payload_persistent,
                payload_env,
                payload_labels,
                payload_from,
                environment,
            )
            .await;
            // Log structured context BEFORE losing the outcome to classify_*.
            // BootCrash/ProvisionError still produce a user-facing error
            // body via classify_attempt_decision; these logs are for
            // operators reading service.log.
            if let ProvisionAttemptOutcome::BootCrash { ref tail } = outcome {
                // The tail goes to the caller in the 500 body; without it here
                // service.log records that a boot died but never why, and the
                // reason survives only inside the session's process.log.
                error!(
                    id,
                    cause = %capsem_core::session::boot_failure_summary(tail),
                    "capsem-process exited before reaching ready"
                );
            } else if let ProvisionAttemptOutcome::ProvisionError(ref e) = outcome {
                error!(id, error = format!("{e:#}"), "provision failed");
            }
            match classify_attempt_decision(outcome, &id) {
                AttemptDecision::Succeed(uds_path) => Some(Ok(uds_path)),
                AttemptDecision::RetryAfterCleanup => None, // poll_until retries
                AttemptDecision::BailWithError(err) => Some(Err(err)),
            }
        }
    })
    .await;

    // All spawn/retry attempts have published or failed. Image setup has its
    // own cancellation owner and must not hold shutdown's launch drain.
    drop(_launch);

    match result {
        Ok(Ok(_)) => {
            let created = finish_create(&state, &id, &networks, payload.container, payload.attach).await;
            settle_ownership(&state, &id, ownership, created).await.map(Json)
        }
        Ok(Err(app_err)) => Err(app_err),
        Err(timed_out) => {
            // Exhausted retries on launchd transient. Surface the most
            // recent failed-attempt tail so the user sees what VZ said,
            // even though the actual cause is launchd-side saturation.
            let tail = failed_process_log_tail(&state, &id).await;
            error!(
                id,
                attempts = timed_out.attempts,
                "provision: launchd-cleanup retries exhausted"
            );
            Err(AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "sandbox {id} could not be provisioned after {} attempts ({}). \
                     This typically clears within 10s; please retry. process.log tail:\n\n{tail}\n\n\
                     (full logs: `capsem logs {id}`)",
                    timed_out.attempts, timed_out
                ),
            ))
        }
    }
}

/// A VM that outlived its delegated authority during launch is removed: its
/// requester can no longer learn its ID, use it or delete it.
async fn settle_ownership(
    state: &Arc<ServiceState>,
    id: &str,
    ownership: Option<capsem_core::agent_access::LaunchReservation>,
    created: Result<ProvisionResponse, AppError>,
) -> Result<ProvisionResponse, AppError> {
    let survives = !matches!(&created, Err(error) if error.status != StatusCode::GATEWAY_TIMEOUT);
    let Some(ownership) = ownership.filter(|_| survives) else {
        return created;
    };
    if ownership
        .settle(|| capsem_core::managed_sessions::LeaseClock::now().ok())
        .is_err()
    {
        discard_failed_create(state, id).await;
        return Err(crate::caller_auth::session::denied());
    }
    created
}

async fn automatic_image_selection(
    state: &ServiceState,
    base: capsem_api::environments::EnvironmentRevisionReference,
) -> Result<capsem_api::environments::EnvironmentRevisionReference, AppError> {
    use capsem_service::environment_revisions::{EnvironmentMutationCoordinator, EnvironmentMutationError};
    let mutation_error = crate::environment_routes::mutation_error;
    let current = state
        .environments
        .load_current(&base.environment_id)
        .await
        .map_err(|error| mutation_error(EnvironmentMutationError::Publication(error)))?;
    if current.revision.revision_id != base.revision_id {
        return Err(mutation_error(EnvironmentMutationError::Conflict));
    }
    if let Some(image) = current.document.specification.image {
        if let Some(candidate) = crate::container_setup::images::automatic_update(state, &image).await? {
            return EnvironmentMutationCoordinator::new(state.environments.clone())
                .adopt_automatic_image(base, candidate)
                .await
                .map_err(mutation_error);
        }
    }
    Ok(base)
}

/// Everything `POST /vms/create` does once the VM is registered and running.
/// A create that fails here must leave nothing behind: the caller never
/// learns the VM's id, and a named VM would keep its name. A readiness
/// timeout is the exception -- setup continues under service ownership and
/// the 504 names the VM.
pub(crate) async fn finish_create(
    state: &Arc<ServiceState>,
    id: &str,
    networks: &[uuid::Uuid],
    container: Option<api::ContainerSpec>,
    attach: bool,
) -> Result<ProvisionResponse, AppError> {
    let created = complete_create(state, id, networks, container, attach).await;
    if matches!(&created, Err(error) if error.status != StatusCode::GATEWAY_TIMEOUT) {
        discard_failed_create(state, id).await;
    }
    created
}

pub(crate) async fn complete_create(
    state: &Arc<ServiceState>,
    id: &str,
    networks: &[uuid::Uuid],
    container: Option<api::ContainerSpec>,
    attach: bool,
) -> Result<ProvisionResponse, AppError> {
    crate::environment_launch::initialize(state, id)
        .await
        .map_err(|error| AppError::new(StatusCode::SERVICE_UNAVAILABLE, error))?;
    let response = provision_response_for_running(state, id.to_owned(), None)?;
    network_routes::attach_provisioned(state, id, networks).await?;
    if container.is_none() {
        // A `--from` clone boots its source's staged image, if it had one.
        container_setup::restore_ready_with_transport(state, id, attach).await?;
    }
    if let Some(spec) = container {
        container_setup::start(state, id.to_owned(), spec);
        container_setup::require_ready(state, id).await?;
    }
    Ok(response)
}

/// The VM goes and its name is freed, but its ledger and logs are kept as a
/// failed session: they hold the record of why the create failed -- a
/// policy-refused pull's audit row lives in this VM's own ledger. The host
/// owner drains it directly, without waiting for the guest to finish booting.
async fn discard_failed_create(state: &Arc<ServiceState>, id: &str) {
    // Resolved first: a teardown that fails -- a ledger too damaged to read --
    // must not also lose the ledger it could not read.
    let session_dir = resolve_session_dir(state, id).ok();
    if let Err(error) = shutdown_vm_process(state, id, ShutdownMode::FailedCreate, None).await {
        error!(vm_id = id, error = %error.body.error, "failed create did not shut down cleanly");
    }
    if let Some(session_dir) = session_dir {
        let (owner, vm_id) = (Arc::clone(state), id.to_owned());
        let kept = tokio::task::spawn_blocking(move || owner.preserve_failed_session_dir(&session_dir, &vm_id)).await;
        if !matches!(kept, Ok(Some(_))) {
            warn!(vm_id = id, "failed create's session could not be kept for post-mortem");
        }
    }
    if let Some(key) = persistent_registry_key_for_route_id(state, id) {
        match state.off_worker(move |state| state.forget_persistent_entry(&key)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => error!(vm_id = id, error = %error, "failed create kept its name"),
            Err(error) => error!(vm_id = id, error = %error.body.error, "failed create kept its name"),
        }
    }
    network_routes::vm_deleted(state, id).await;
}

/// The caller's view of a failed provision: the whole cause chain, since the
/// top context alone ("load the policy inputs") never says why.
pub(crate) fn provision_failure(e: &anyhow::Error) -> AppError {
    if let Some(refusal) = e.downcast_ref::<crate::lifecycle_readiness::SelectionRefusal>() {
        return AppError::new(refusal.0.status, refusal.0.body.error.clone());
    }
    let message = format!("{e:#}");
    let status = if message.contains("already exists") {
        StatusCode::CONFLICT
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    AppError::new(status, format!("provision failed: {message}"))
}

#[cfg(test)]
mod tests;
