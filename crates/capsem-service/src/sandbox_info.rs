//! The `SandboxInfo` a list or info route reports for one VM, and the list.
use super::*;

/// The list/info row of a running VM, from its in-memory record alone.
pub(super) fn running_sandbox_info(i: &InstanceInfo) -> SandboxInfo {
    let mut info = SandboxInfo::new(i.id.clone(), i.pid, VmLifecycleState::Running, i.persistent);
    info.environment = i.environment.as_ref().map(|binding| {
        let reference = |reference: &capsem_logger::events::EnvironmentRevisionParent| {
            capsem_api::environments::EnvironmentRevisionReference {
                environment_id: reference.environment_id.clone(),
                revision_id: reference.revision_id.clone(),
            }
        };
        capsem_api::SandboxEnvironment {
            boot: binding.acknowledged.then(|| reference(&binding.boot)),
            live_policy: binding.acknowledged.then(|| reference(&binding.live_policy)),
            desired: reference(&binding.desired),
            owner_generation: Some(i.generation.to_string()),
            policy_digest: binding.acknowledged.then(|| binding.policy_digest.clone()),
            pending_restart: binding.acknowledged.then_some(binding.pending_restart),
            unavailable_credentials: binding.unavailable_credentials.clone(),
        }
    });
    info.name = Some(i.name.clone());
    info.terminal = i.terminal.clone();
    info.browser_request = i.browser_request.clone();
    info.ram_mb = Some(i.ram_mb);
    info.cpus = Some(i.cpus);
    info.version = Some(i.base_version.clone());
    info.forked_from = i.forked_from.clone();
    info.labels = non_empty_labels(i.labels.clone());
    info.uptime_secs = Some(i.start_time.elapsed().as_secs());
    info.can_resume = false;
    info.refresh_available_actions();
    info
}

/// The list/info row of a stopped, suspended or defunct persistent VM. A
/// blocked resume explains itself: as the crash's last error for a defunct
/// VM, as the reason otherwise.
pub(super) fn inactive_sandbox_info(
    vm_id: String,
    entry: &PersistentVmEntry,
    status: VmLifecycleState,
    can_resume: bool,
    blocked_reason: Option<String>,
) -> SandboxInfo {
    let mut info = SandboxInfo::new(vm_id, 0, status, true);
    info.environment = entry
        .environment
        .as_ref()
        .map(|reference| capsem_api::SandboxEnvironment {
            boot: None,
            live_policy: None,
            desired: capsem_api::environments::EnvironmentRevisionReference {
                environment_id: reference.environment_id.clone(),
                revision_id: reference.revision_id.clone(),
            },
            owner_generation: None,
            policy_digest: None,
            pending_restart: None,
            unavailable_credentials: Vec::new(),
        });
    info.name = Some(entry.name.clone());
    info.ram_mb = Some(entry.ram_mb);
    info.cpus = Some(entry.cpus);
    info.version = Some(entry.base_version.clone());
    info.forked_from = entry.forked_from.clone();
    info.description = entry.description.clone();
    info.labels = non_empty_labels(entry.labels.clone());
    info.can_resume = can_resume;
    if can_resume {
        info.resume_blocked_reason = None;
        // Why Capsem stopped it on its own, until it runs again.
        info.last_error = entry.last_error.clone();
    } else if entry.defunct {
        info.last_error = blocked_reason;
    } else {
        info.resume_blocked_reason = blocked_reason;
    }
    info.refresh_available_actions();
    info
}

/// The list's lifecycle rows, and each listed VM's session directory in the
/// same order.
pub(super) fn build_list_response(state: &ServiceState) -> (ListResponse, Vec<PathBuf>) {
    let mut sandboxes: Vec<SandboxInfo> = Vec::new();
    let mut session_dirs = Vec::new();

    // Running instances, from their in-memory records.
    {
        let instances = state.instances.lock().unwrap();
        for i in instances.values() {
            sandboxes.push(running_sandbox_info(i));
            session_dirs.push(i.session_dir.clone());
        }
    }

    // Stopped/Suspended/Defunct persistent VMs (not in instances map).
    // `Defunct` surfaces a boot failure so users see the problem in
    // `capsem list` instead of a misleading "Stopped" -- last_error
    // carries the tail of process.log for one-line diagnosis.
    let inactive_persistent: Vec<PersistentVmEntry> = {
        let registry = state.persistent_registry.lock().unwrap();
        let instances = state.instances.lock().unwrap();
        registry
            .list()
            .filter(|entry| !instances.contains_key(&persistent_entry_vm_id(entry)))
            .cloned()
            .collect()
    };
    for entry in inactive_persistent {
        let vm_id = persistent_entry_vm_id(&entry);
        let (status, can_resume, blocked_reason) = state.persistent_entry_resume_state_cached(&entry);
        sandboxes.push(inactive_sandbox_info(vm_id, &entry, status, can_resume, blocked_reason));
        session_dirs.push(entry.session_dir.clone());
    }

    for (info, session_dir) in sandboxes.iter_mut().zip(&session_dirs) {
        info.app = container_setup::source_app(state, &info.id, session_dir);
    }
    (ListResponse { sandboxes }, session_dirs)
}

pub(super) async fn list_response(state: &Arc<ServiceState>) -> Result<ListResponse, AppError> {
    // The fingerprint stats and hashes files for every inactive entry; the
    // UI polls this route, so it runs off the worker as one unit.
    let (mut response, session_dirs) = state.off_worker(|state| list_lifecycle(&state)).await?;
    // Every VM's totals, from each ledger handle's memory: no reader round
    // trip and no SQLite read per poll.
    let counters = futures::future::join_all(
        response
            .sandboxes
            .iter()
            .zip(&session_dirs)
            .map(|(info, session_dir)| ledger_routes::activity::counters_if_ready(state, &info.id, session_dir)),
    )
    .await;
    for (info, counters) in response.sandboxes.iter_mut().zip(counters) {
        info.pending_approval_count = state.pending_approval_count(&info.id);
        if let Some(counters) = counters {
            ledger_routes::activity::apply_totals(info, &counters);
        }
    }
    Ok(response)
}

pub(super) async fn handle_list(
    actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
) -> axum::response::Response {
    let mut response = match list_response(&state).await {
        Ok(response) => response,
        Err(error) => return error.into_response(),
    };
    response
        .sandboxes
        .retain(|info| actor.require_vm_manager(&info.id).is_ok());
    json_bytes_response(Bytes::from(serde_json::to_vec(&response).unwrap_or_default()))
}

fn list_lifecycle(state: &ServiceState) -> (ListResponse, Vec<PathBuf>) {
    state.reconcile_persistent_defunct_from_logs();
    let fingerprint = list_response_fingerprint(state);
    if let Some(cached) = state.list_response_cache.get(&fingerprint) {
        return (*cached).clone();
    }

    let started = std::time::Instant::now();
    let listed = build_list_response(state);
    state
        .list_response_cache
        .record_load(started.elapsed(), capsem_cache::LoadStatus::Success);
    (*state.list_response_cache.publish(fingerprint, listed)).clone()
}
