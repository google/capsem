use super::*;

mod guest_env;
mod provision;
mod resume;
mod resume_process;
mod run;
#[cfg(test)]
pub(crate) use resume_process::configure_resume_storage;
pub(crate) use run::handle_run;
mod saved_state;
pub(crate) use saved_state::has_complete_checkpoint;
mod session_dirs;
pub(crate) use resume::handle_resume;
#[cfg(test)]
pub(crate) use resume::stop_failed_resume_process_under_lock;
mod transcript;
pub(crate) use session_dirs::claim_persistent_name;
use session_dirs::{current_session_dir, remove_purged_session_dir};
pub(crate) use session_dirs::{settle_persistent_session_dir, settle_persistent_session_dir_for_vm};
pub(super) use transcript::handle_history_transcript;

/// Wall-clock milliseconds for network membership rows.
pub(super) fn unix_time_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

// History endpoints

/// Helper: resolve session_dir from instance ID (running or persistent).
pub(super) fn persistent_entry_vm_id(entry: &PersistentVmEntry) -> String {
    if !entry.id.trim().is_empty() {
        return entry.id.clone();
    }
    entry
        .session_dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(&entry.name)
        .to_string()
}

pub(super) fn persistent_resume_state_fingerprint(state: &ServiceState, entry: &PersistentVmEntry) -> String {
    let arch = capsem_assets::asset_manager::host_manifest_arch();
    let rootfs = capsem_core::session::system_overlay_metadata(&entry.session_dir).ok();
    json!({
        "id": persistent_entry_vm_id(entry),
        "legacy_profile_id": entry.legacy_profile_id,
        "asset_pins": entry.asset_pins,
        "session_dir": entry.session_dir,
        "suspended": entry.suspended,
        "defunct": entry.defunct,
        "last_error": entry.last_error,
        "installed_manifest": small_file_fingerprint(&state.assets_dir.join("manifest.json")),
        "parent_manifest": state.assets_dir.parent().and_then(|parent| small_file_fingerprint(&parent.join("manifest.json"))),
        "rootfs": rootfs.as_ref().and_then(metadata_fingerprint),
        "kernel": file_metadata_fingerprint(&boot_asset_pin_path(&state.assets_dir, arch, &entry.asset_pins.kernel)),
        "initrd": file_metadata_fingerprint(&boot_asset_pin_path(&state.assets_dir, arch, &entry.asset_pins.initrd)),
        "rootfs_asset": file_metadata_fingerprint(&boot_asset_pin_path(&state.assets_dir, arch, &entry.asset_pins.rootfs)),
    })
    .to_string()
}

pub(super) fn small_file_fingerprint(path: &StdPath) -> Option<String> {
    std::fs::read(path)
        .ok()
        .map(|bytes| format!("xxh3-128:{:032x}", capsem_crypto::xxh3::hash(&bytes)))
}

pub(super) fn file_metadata_fingerprint(path: &StdPath) -> Option<(u64, u128)> {
    metadata_fingerprint(&std::fs::metadata(path).ok()?)
}

fn metadata_fingerprint(metadata: &std::fs::Metadata) -> Option<(u64, u128)> {
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((metadata.len(), modified))
}

pub(super) fn find_persistent_entry_by_route_id(state: &ServiceState, id: &str) -> Option<PersistentVmEntry> {
    let registry = state.persistent_registry.lock().unwrap();
    let entry = registry
        .list()
        .find(|entry| persistent_entry_vm_id(entry) == id)
        .cloned();
    entry
}

pub(super) fn persistent_registry_key_for_route_id(state: &ServiceState, id: &str) -> Option<String> {
    let registry = state.persistent_registry.lock().unwrap();
    let key = registry
        .list()
        .find(|entry| persistent_entry_vm_id(entry) == id)
        .map(|entry| entry.name.clone());
    key
}

pub(super) fn resolve_session_dir(state: &ServiceState, id: &str) -> Result<PathBuf, AppError> {
    let instances = state.instances.lock().unwrap();
    if let Some(i) = instances.get(id) {
        return Ok(i.session_dir.clone());
    }
    drop(instances);
    if let Some(entry) = find_persistent_entry_by_route_id(state, id) {
        return Ok(entry.session_dir);
    }
    Err(AppError::vm_not_found(id))
}

/// GET /vms/{id}/history -- unified command history (exec + audit events).
pub(super) async fn handle_history(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Query(params): Query<api::HistoryQuery>,
) -> Result<Json<api::HistoryResponse>, AppError> {
    Ok(Json(ledger_routes::history::history_page(&state, &id, &params).await?))
}

/// GET /vms/{id}/history/processes -- process-centric view of audit events.
pub(super) async fn handle_history_processes(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Result<Json<api::HistoryProcessesResponse>, AppError> {
    let session_dir = resolve_session_dir(&state, &id)?;
    let counters =
        ledger_routes::activity::read_counters(&state, &id, "history", &session_dir.join("session.db")).await?;
    Ok(Json(api::HistoryProcessesResponse {
        processes: ledger_routes::activity::history_processes(&counters, 100),
    }))
}

/// GET /vms/{id}/history/counts -- exec and audit event counts.
pub(super) async fn handle_history_counts(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Result<Json<api::HistoryCountsResponse>, AppError> {
    let session_dir = resolve_session_dir(&state, &id)?;
    let counters =
        ledger_routes::activity::read_counters(&state, &id, "history", &session_dir.join("session.db")).await?;
    Ok(Json(api::HistoryCountsResponse {
        exec_count: counters.exec.started,
        audit_count: counters.audit.events,
    }))
}

/// Acquire the host-wide VZ lifecycle flock (`startup::VzHostLock`)
/// from an async context. The underlying `flock(2)` syscall is blocking
/// and can wait on a sibling service; wrap in `spawn_blocking` so we
/// don't stall a tokio worker.
///
/// Default wait budget is 60s -- the longest single suspend under `-n 4`
/// test load observed is ~15s, so 60s absorbs the typical p99. Returning
/// 503 on timeout tells the caller "try again" instead of blocking
/// indefinitely.
pub(super) fn requires_vz_host_lock() -> bool {
    cfg!(target_os = "macos")
}

/// Every canonical VM ID a clone `--from` reference may resolve to (matching
/// either canonical ID or display name), sorted and deduplicated.
pub(super) fn clone_source_ids(state: &ServiceState, from: &str) -> Vec<String> {
    let mut ids: Vec<String> = {
        let registry = state.persistent_registry.lock().unwrap();
        registry
            .list()
            .filter(|entry| persistent_entry_vm_id(entry) == from || entry.name == from)
            .map(persistent_entry_vm_id)
            .collect()
    };
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// The shared lifecycle rail for creating `id`, and for every VM its `--from`
/// reference may resolve to: a source must not start while its disk is copied.
pub(super) async fn share_for_create<'a>(
    state: &'a ServiceState,
    id: &str,
    from: Option<&str>,
) -> capsem_service::lifecycle::SharedGuard<'a> {
    if state.lifecycle.starts_are_exclusive() {
        return state.lifecycle.share(&[]).await;
    }
    loop {
        let sources = from
            .map(|reference| clone_source_ids(state, reference))
            .unwrap_or_default();
        let ids: Vec<&str> = std::iter::once(id).chain(sources.iter().map(String::as_str)).collect();
        let guard = state.lifecycle.share(&ids).await;
        // A name or ID may have been reassigned while waiting on the locks.
        let current = from
            .map(|reference| clone_source_ids(state, reference))
            .unwrap_or_default();
        if current == sources {
            return guard;
        }
        drop(guard);
    }
}

pub(super) async fn acquire_vz_host_lock(
    mode: startup::VzHostLockMode,
) -> Result<Option<startup::VzHostLock>, AppError> {
    // This lock exists solely for an Apple Virtualization.framework
    // save/restore constraint. KVM VMs have independent VM fds and device
    // state; forcing every Linux service/xdist worker through the same flock
    // lets an exclusive suspend waiter starve behind unrelated cold starts.
    if !requires_vz_host_lock() {
        return Ok(None);
    }

    let result =
        tokio::task::spawn_blocking(move || startup::VzHostLock::acquire(mode, std::time::Duration::from_secs(60)))
            .await
            .map_err(|e| {
                AppError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("vz host lock task panicked: {e}"),
                )
            })?;
    match result {
        Ok(Some(guard)) => Ok(Some(guard)),
        Ok(None) => Err(AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "another process holds the Apple VZ save/restore lock; retry shortly".into(),
        )),
        Err(e) => Err(AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("vz host lock acquire failed: {e:#}"),
        )),
    }
}

/// Await the original child owner, then force its exact unreaped child after timeout.
/// The exit publication is separate from reaper filesystem retirement because
/// suspend/restore can hold the lifecycle lock that retirement must acquire.
pub(super) async fn wait_for_process_exit(
    state: &ServiceState,
    id: &str,
    generation: uuid::Uuid,
    timeout: std::time::Duration,
) -> Result<bool, AppError> {
    match tokio::time::timeout(timeout, state.retirements.wait_exit(id, generation)).await {
        Ok(result) => return result.map_err(child_owner_error),
        Err(_) => tracing::warn!(id, "original VM child did not exit within timeout"),
    }
    signal_vm_process(state, id, generation, process_control::Signal::Kill).await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.retirements.wait_exit(id, generation),
    )
    .await
    .map_err(|_| {
        AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "original VM child exit not confirmed".into(),
        )
    })?
    .map_err(child_owner_error)?;
    Ok(false)
}

pub(super) async fn signal_vm_process(
    state: &ServiceState,
    id: &str,
    generation: uuid::Uuid,
    signal: process_control::Signal,
) -> Result<(), AppError> {
    state
        .retirements
        .signal(id, generation, signal)
        .await
        .map_err(child_owner_error)?;
    Ok(())
}

fn child_owner_error(error: anyhow::Error) -> AppError {
    tracing::warn!(%error,"original VM child authority unavailable");
    AppError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "original VM child authority unavailable".into(),
    )
}

/// Shutdown a running VM process by ID. Returns (session_dir, persistent, pid).
///
/// `ShutdownMode::Retain` sends `ServiceToProcess::Shutdown` via IPC so
/// the guest agent can `sync()` and bash can save history, then waits for
/// natural exit. capsem-process stops the VM as soon as the guest reports
/// `ShutdownComplete` (capsem-process/src/vsock/shutdown.rs), so a clean
/// stop costs the shell's exit and the final sync, not a timer;
/// `SHUTDOWN_COMPLETE_TIMEOUT_SECS` bounds the sync. Required for `handle_stop` on persistent VMs
/// (preserves workspace state) and `handle_run` (the host ledger records the
/// session's final counters after exit).
///
/// `ShutdownMode::Discard` means the caller is permanently deleting the session,
/// so its guest state and per-session ledger are explicitly disposable. Kill
/// capsem-process directly rather than paying its retained-session fs-monitor
/// reconciliation and WAL checkpoint. Closing the process tears down the VM;
/// the service still waits for that exit before deleting the session tree.
///
/// Either way, UDS socket / `.ready` files are removed inline and the
/// instance is removed from the registry before return. The leak detector
/// and suspend/resume both rely on "process is gone when this returns".
pub(super) async fn shutdown_vm_process(
    state: &ServiceState,
    id: &str,
    mode: ShutdownMode,
    expected_generation: Option<uuid::Uuid>,
) -> Result<Option<(PathBuf, bool, u32)>, AppError> {
    stop_vm_process(state, id, mode, expected_generation, None).await
}

/// `shutdown_vm_process`, recording `reason` in the host ledger when the stop
/// is Capsem's own decision.
pub(super) async fn stop_vm_process(
    state: &ServiceState,
    id: &str,
    mode: ShutdownMode,
    expected_generation: Option<uuid::Uuid>,
    reason: Option<&str>,
) -> Result<Option<(PathBuf, bool, u32)>, AppError> {
    // Teardown must not overlap save/restore or this VM's start, but
    // independent cold starts may.
    let _vz_guard = state.lifecycle.share(&[id]).await;
    let _vz_host_guard = acquire_vz_host_lock(startup::VzHostLockMode::Shared).await?;

    // Serialize teardown: VZ, WAL checkpoint, and socket cleanup contend; a
    // timeout can SIGKILL capsem-process mid-checkpoint and leave a WAL behind.
    let _shutdown_guard = state.shutdown_lock.lock().await;

    let snapshot = {
        let instances = state.instances.lock().unwrap();
        if instances
            .get(id)
            .is_some_and(|i| expected_generation.is_some_and(|expected| expected != i.generation))
        {
            return Err(AppError::new(
                StatusCode::CONFLICT,
                "VM spawn generation changed; cleanup ownership refused".into(),
            ));
        }
        let result = instances.get(id).map(|i| {
            (
                i.uds_path.clone(),
                i.session_dir.clone(),
                i.pid,
                i.generation,
                owner_connection::OwnerConnection::capture(i),
            )
        });
        drop(instances);
        result
    };
    let Some((uds_path, session_dir, pid, generation, owner)) = snapshot else {
        drop(_shutdown_guard);
        drop(_vz_host_guard);
        drop(_vz_guard);
        if let Some(generation) = expected_generation {
            state
                .retirements
                .wait(id, generation)
                .await
                .map_err(|error| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        }
        return Ok(None);
    };

    // Claim before signalling. The watcher may already have claimed a process
    // which exited independently; otherwise this intentional shutdown owns
    // the record and the watcher must not preserve it as a crash.
    state.retirements.is_live(id, generation).map_err(child_owner_error)?;
    let Some(claimed) = claim_shutdown_instance(state, id, generation, mode) else {
        // A watcher or replacement owns this ID now. A stale observation has
        // no authority over its workload, ledger, process or socket paths.
        drop(_shutdown_guard);
        drop(_vz_host_guard);
        drop(_vz_guard);
        if mode == ShutdownMode::DiscardTemporary && state.instances.lock().unwrap().contains_key(id) {
            return Ok(None);
        }
        state
            .retirements
            .wait(id, generation)
            .await
            .map_err(|error| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        return Ok(None);
    };
    let persistent = claimed.persistent;
    let mode = mode.for_claimed(persistent);
    state.containers.cancel_and_wait(id).await;
    state.unregister_session_db_handle(id);

    let grant_retirement = state
        .connections
        .stop_runtime(
            id,
            generation,
            connection_routes::lifecycle::stop_policy(persistent, mode.retains_state()),
        )
        .await;

    if mode == ShutdownMode::FailedCreate {
        // No workload was acknowledged. The guest agent may not exist yet;
        // the host signal handler stops the VM and drains its producer instead.
        signal_vm_process(state, id, generation, process_control::Signal::Terminate).await?;
    } else if mode.retains_state() {
        // Send shutdown command via IPC (or SIGTERM as fallback).
        let channel = match owner {
            Ok(owner) => owner.open(state, "capsem-service", true).await,
            Err(error) => Err(error),
        };
        if let Ok((tx, _)) = channel {
            capsem_core::try_send!(
                "ipc_graceful_shutdown",
                tx.send(ServiceToProcess::Shutdown { keep_files: persistent }).await
            );
        } else {
            signal_vm_process(state, id, generation, process_control::Signal::Terminate).await?;
        }
    } else {
        // Destructive delete has no state to flush. SIGKILL also prevents the
        // ordinary signal handler from doing a full workspace reconciliation
        // whose output would be deleted immediately afterward.
        signal_vm_process(state, id, generation, process_control::Signal::Kill).await?;
    }

    tracing::debug!(id, "shutdown_vm_process removing instance");

    // Await original child exit (owned SIGKILL fallback), then clean up
    // sockets. Synchronous: callers must not see "shutdown returned" while
    // the process is still alive (leak detector + suspend/resume rely on it).
    let exited_cleanly = wait_for_process_exit(state, id, generation, mode.exit_timeout()).await?;
    if !exited_cleanly && mode.retains_state() {
        // The guest was killed mid-sync on a shutdown that promised to keep
        // its state. Whatever had not reached the disk is gone, and this is
        // the only place that knows it.
        tracing::error!(
            id,
            timeout_secs = mode.exit_timeout().as_secs(),
            "VM was killed before it finished flushing; writes made just before stop may be lost"
        );
    }
    state.ledger_workers.shutdown(id).await.map_err(|error| {
        AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to stop session ledger worker for {id}: {error}"),
        )
    })?;
    let _ = std::fs::remove_file(&uds_path);
    let _ = std::fs::remove_file(uds_path.with_extension("ready"));
    state
        .record_host_session_stopped(id, "stopped", reason, mode.retains_state())
        .await
        .map_err(|error| {
            AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("host ledger stop failed for {id}: {error}"),
            )
        })?;

    drop(_shutdown_guard);
    drop(_vz_host_guard);
    drop(_vz_guard);
    let retired = state
        .retirements
        .wait(id, generation)
        .await
        .map_err(|error| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if expected_generation.is_some() && !retired {
        return Err(AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "original child retirement is unknown".into(),
        ));
    }
    grant_retirement?;
    Ok(Some((session_dir, persistent, pid)))
}

/// Finish a teardown once it is accepted, even if its caller hangs up: a
/// client that gives up midway must not leave a dead sandbox's files behind,
/// or a deleted sandbox still listed.
async fn to_completion<T: Send + 'static>(
    job: impl std::future::Future<Output = Result<T, AppError>> + Send + 'static,
) -> Result<T, AppError> {
    tokio::spawn(tracing::Instrument::in_current_span(job))
        .await
        .map_err(|error| {
            AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("sandbox teardown ended unexpectedly: {error}"),
            )
        })?
}

pub(super) async fn handle_suspend(
    _actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Result<Json<api::VmActionResponse>, AppError> {
    to_completion(suspend_registered_vm(State(state), Path(id))).await
}

/// The kernel-bound guest lifecycle owner also uses the shared suspend effect.
#[tracing::instrument(name = "handle_suspend", skip_all, fields(vm_id = %id))]
pub(super) async fn suspend_registered_vm(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Result<Json<api::VmActionResponse>, AppError> {
    // Apple VZ can corrupt a sibling VirtioFS overlay when save/restore calls
    // overlap. Hold the service-wide lock until exit and checkpoint durability.
    let _vz_guard = state.lifecycle.vz.write().await;
    // The host-wide flock also serializes pytest-xdist service processes.
    let _vz_host_guard = acquire_vz_host_lock(startup::VzHostLockMode::Exclusive).await?;

    let owner = {
        let mut instances = state.instances.lock().unwrap();
        let i = instances.get_mut(&id).ok_or_else(|| AppError::vm_not_found(&id))?;
        if !i.persistent {
            return Err(AppError::new(
                StatusCode::BAD_REQUEST,
                "ephemeral VMs cannot be suspended (persist first)".into(),
            ));
        }
        if !capsem_proto::warm_suspend_available() {
            return Err(AppError::new(
                StatusCode::NOT_IMPLEMENTED,
                capsem_proto::WARM_SUSPEND_UNAVAILABLE.into(),
            ));
        }
        let result = owner_connection::OwnerConnection::capture(i);
        drop(instances);
        result
    }
    .map_err(|e| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let uds_path = owner.uds_path.clone();
    let generation = owner.generation();
    let (tx, rx) = owner
        .open(&state, "capsem-service", false)
        .await
        .map_err(|e| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    tx.send(ServiceToProcess::Suspend).await.map_err(|e| {
        AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to send suspend command: {e}"),
        )
    })?;

    // Wait for process exit (channel closed). The process sends StateChanged {"Suspended"}
    // right before exiting. We must wait for full exit to avoid a race condition where
    // a subsequent resume request fails with permission denied because the old process
    // hasn't released the checkpoint file yet.
    let confirmation = match tokio::time::timeout(std::time::Duration::from_secs(SUSPEND_CONFIRM_TIMEOUT_SECS), async {
        let mut suspended = false;
        loop {
            match rx.recv().await {
                Ok(message) => {
                    if let Some(confirmation) = observe_suspend_message(message, &mut suspended) {
                        return confirmation;
                    }
                }
                Err(error) => {
                    if !suspended {
                        tracing::warn!(%error, "suspend IPC channel closed before confirmation");
                    }
                    return suspend_channel_closed(suspended);
                }
            }
        }
    })
    .await
    {
        Ok(confirmation) => confirmation,
        Err(_) => SuspendConfirmation::TimedOut,
    };
    // A normal owner exit may already have removed its registry entry; a
    // replacement must never inherit the old suspend's cleanup or result.
    owner
        .validate(&state, true)
        .map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, e))?;

    let failure = match suspend_failure(confirmation) {
        Some(SuspendFailure::RolledBack(error)) => {
            // A recovered acknowledgement must still own a live registry
            // slot; it cannot use the retiring-owner exception above.
            owner
                .validate(&state, false)
                .map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, e))?;
            tracing::warn!(id, "suspend rolled back; retaining current running owner");
            return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error));
        }
        Some(SuspendFailure::Fatal { outcome, error }) => Some((outcome, error)),
        None => None,
    };
    if let Some((outcome, error)) = failure {
        // The owner confirmed neither suspend nor rollback. Leaving it alive
        // would leak a wedged Apple VZ instance (seen in the wild: 945
        // orphan temp dirs accumulated over one test run). SIGKILL the
        // child, reclaim the instance slot, and surface the error.
        signal_vm_process(&state, &id, generation, process_control::Signal::Kill).await?;
        wait_for_process_exit(&state, &id, generation, std::time::Duration::from_millis(500)).await?;
        tracing::warn!(id, outcome, "handle_suspend removing failed instance");
        state.evict_instance(&id, owner.generation());
        let _ = std::fs::remove_file(&uds_path);
        let _ = std::fs::remove_file(uds_path.with_extension("ready"));
        return Err(AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error));
    }

    // Channel closure proves the process released IPC; prove the process also
    // released its VZ checkpoint and VirtioFS share before resume can spawn a
    // replacement. The helper bounds natural exit, then SIGKILLs and waits for
    // reaping instead of guessing that a fixed post-kill sleep was sufficient.
    wait_for_process_exit(&state, &id, generation, std::time::Duration::from_millis(500)).await?;
    owner
        .validate(&state, true)
        .map_err(|e| AppError::new(StatusCode::BAD_GATEWAY, e))?;

    state
        .connections
        .stop_runtime(&id, generation, capsem_credentials::GrantStopPolicy::Preserve)
        .await?;

    tracing::warn!(id, "handle_suspend (success) removing instance");
    state.evict_instance(&id, owner.generation());
    state.unregister_session_db_handle(&id);
    let _ = std::fs::remove_file(&uds_path);
    let _ = std::fs::remove_file(uds_path.with_extension("ready"));

    // Update persistent registry (saves to disk, so off the worker).
    if let Some(key) = persistent_registry_key_for_route_id(&state, &id) {
        let suspended_id = id.clone();
        state
            .off_worker(move |state| {
                let mut registry = state.persistent_registry.lock().unwrap();
                if let Some(entry) = registry.get_mut(&key) {
                    entry.suspended = true;
                    entry.checkpoint_path = Some(RESUME_CHECKPOINT_NAME.to_string());
                    if let Err(e) = registry.save() {
                        error!(id = suspended_id, error = %e, "failed to save persistent registry");
                    }
                }
            })
            .await?;
    }

    Ok(Json(api::VmActionResponse { success: true }))
}

pub(super) async fn handle_stop(
    _actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Result<Json<api::StopResponse>, AppError> {
    to_completion(stop_owned(state, id)).await
}

async fn stop_owned(state: Arc<ServiceState>, id: String) -> Result<Json<api::StopResponse>, AppError> {
    // shutdown_vm_process now waits for actual process exit and cleans the
    // socket inline -- when it returns, resume can immediately reuse the
    // path without a SO_REUSEADDR-style race. Graceful so persistent VMs
    // get bash history + filesystem sync before teardown.
    if let Some((session_dir, persistent, _pid)) = shutdown_vm_process(&state, &id, ShutdownMode::Retain, None).await? {
        if !persistent {
            // Ephemeral stop owns deletion just like DELETE: wait for the
            // contained cleanup and surface errors before acknowledging it.
            state
                .off_worker(move |state| state.delete_session_dir(&session_dir))
                .await?
                .map_err(|error| {
                    AppError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("ephemeral session cleanup failed: {error:#}"),
                    )
                })?;
        }
        Ok(Json(api::StopResponse {
            success: true,
            persistent,
        }))
    } else {
        Err(AppError::vm_not_found(&id))
    }
}

pub(super) async fn handle_delete(
    _actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Result<Json<api::VmActionResponse>, AppError> {
    to_completion(delete_owned(state, id)).await
}

async fn delete_owned(state: Arc<ServiceState>, id: String) -> Result<Json<api::VmActionResponse>, AppError> {
    // Delete fast-paths through direct process teardown: the session dir is
    // about to be removed, so guest sync() and bash history don't matter.
    let session_dir =
        if let Some((session_dir, _, _pid)) = shutdown_vm_process(&state, &id, ShutdownMode::Discard, None).await? {
            session_dir
        } else {
            // Not running -- check persistent registry for stopped VM
            if let Some(entry) = find_persistent_entry_by_route_id(&state, &id) {
                entry.session_dir
            } else {
                return Err(AppError::vm_not_found(&id));
            }
        };

    let _deletion_guard = connection_routes::lifecycle::deletion(&state, &id).await?;
    let session_dir = current_session_dir(&state, &id, session_dir);

    // DELETE is a destructive contract. Validate registry-derived paths,
    // perform the blocking removal off the async runtime, and do not report
    // success until the directory is actually gone. Failed VM exits use the
    // separate `preserve_failed_session_dir` path; a clean delete must never
    // be relabelled as a failure.
    state.unregister_session_db_handle(&id);
    state.ledger_workers.shutdown(&id).await.map_err(|error| {
        AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to stop session ledger worker for {id}: {error}"),
        )
    })?;
    let state_clone = Arc::clone(&state);
    tokio::task::spawn_blocking(move || state_clone.delete_session_dir(&session_dir))
        .await
        .map_err(|error| {
            AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("delete session task failed: {error}"),
            )
        })?
        .map_err(|error| {
            AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("delete session state failed: {error:#}"),
            )
        })?;

    // Unregister from persistent registry only after filesystem deletion
    // succeeds. An unsafe or failed delete therefore remains discoverable
    // and can be retried after the underlying problem is repaired.
    if let Some(key) = persistent_registry_key_for_route_id(&state, &id) {
        state
            .off_worker(move |state| state.forget_persistent_entry(&key))
            .await?
            .map_err(|error| {
                AppError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("unregister deleted session failed: {error:#}"),
                )
            })?;
    }

    network_routes::vm_deleted(&state, &id).await;
    Ok(Json(api::VmActionResponse { success: true }))
}

pub(super) fn provision_response_for_running(
    state: &ServiceState,
    id: String,
    expected_generation: Option<uuid::Uuid>,
) -> Result<ProvisionResponse, AppError> {
    let instances = state.instances.lock().unwrap();
    let instance = instances.get(&id).ok_or_else(|| {
        AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("provisioned VM missing from runtime registry: {id}"),
        )
    })?;
    if expected_generation.is_some_and(|generation| instance.generation != generation) {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "provision response owner generation changed".into(),
        ));
    }
    let status = VmLifecycleState::Running;
    let response = ProvisionResponse::new(
        id,
        instance.name.clone(),
        status,
        instance.persistent,
        false,
        status.available_actions(instance.persistent, false),
    );
    drop(instances);
    Ok(response)
}

pub(super) async fn handle_persist(
    _actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(payload): Json<PersistRequest>,
) -> Result<Json<PersistResponse>, AppError> {
    let name = &payload.name;
    validate_vm_name(name).map_err(|e| AppError::new(StatusCode::BAD_REQUEST, e.to_string()))?;

    let _selection = state.policy_mutation.begin().await;
    // Find the running ephemeral instance
    let (live_session_dir, asset_pins, ram_mb, cpus, base_version, forked_from, env, generation, labels, environment) = {
        let instances = state.instances.lock().unwrap();
        let i = instances.get(&id).ok_or_else(|| AppError::vm_not_found(&id))?;
        if i.persistent {
            return Err(AppError::new(
                StatusCode::BAD_REQUEST,
                format!("VM \"{}\" is already persistent", id),
            ));
        }
        let result = (
            i.session_dir.clone(),
            i.asset_pins.clone(),
            i.ram_mb,
            i.cpus,
            i.base_version.clone(),
            i.forked_from.clone(),
            i.env.clone(),
            i.generation,
            i.labels.clone(),
            i.environment.as_ref().map(|binding| binding.desired.clone()),
        );
        drop(instances);
        result
    };

    // Managed ownership is immutable for this actual spawn. A save cannot
    // transfer it to persistence, including while create/recovery is pending.
    // The controller retains live intent when its durable metadata is lost.
    let binding = capsem_core::managed_sessions::VmBinding::new(id.clone(), generation)
        .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "invalid VM spawn identity".into()))?;
    if state.managed.owns_vm(&binding).await.map_err(|_| {
        AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "managed ownership admission unavailable".into(),
        )
    })? {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "managed sessions cannot become persistent".into(),
        ));
    }

    // Claim the name and register the session where it lives. The directory
    // moves under persistent/ once the process has exited (see
    // `settle_persistent_session_dir`); a running process holds it by path.
    let entry = PersistentVmEntry {
        environment,
        id: id.clone(),
        name: name.clone(),
        legacy_profile_id: None,
        asset_pins,
        ram_mb,
        cpus,
        base_version,
        created_at: format!(
            "{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
        ),
        session_dir: live_session_dir,
        forked_from,
        description: None,
        suspended: false,
        defunct: false,
        last_error: None,
        checkpoint_path: None,
        env,
        labels,
    };
    let claim_state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || claim_persistent_name(&claim_state, entry, generation))
        .await
        .map_err(|e| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("persist task failed: {e}")))??;

    Ok(Json(PersistResponse {
        success: true,
        name: name.clone(),
    }))
}

pub(super) async fn handle_purge(
    _actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Json(payload): Json<PurgeRequest>,
) -> Result<Json<PurgeResponse>, AppError> {
    to_completion(purge_owned(state, payload)).await
}

async fn purge_owned(state: Arc<ServiceState>, payload: PurgeRequest) -> Result<Json<PurgeResponse>, AppError> {
    let mut ephemeral_purged: u32 = 0;
    let mut persistent_purged: u32 = 0;

    // Collect VMs to purge
    let to_purge: Vec<(String, bool)> = {
        let instances = state.instances.lock().unwrap();
        instances
            .values()
            .filter(|i| !i.persistent || payload.all)
            .map(|i| (i.id.clone(), payload.all))
            .collect()
    };

    let results = futures::future::join_all(to_purge.iter().map(|(id, all)| {
        let state_ref = &state;
        let id = id.clone();
        let all = *all;
        async move {
            // Purge fast-paths for the same reason as delete: every VM
            // here is being destroyed, so the 2.5s graceful floor is pure
            // waste per VM. join_all still runs them concurrently.
            let mode = if all {
                ShutdownMode::Discard
            } else {
                ShutdownMode::DiscardTemporary
            };
            shutdown_vm_process(state_ref, &id, mode, None)
                .await
                .map(|result| result.map(|(session_dir, persistent, _pid)| (id, session_dir, persistent)))
        }
    }))
    .await;

    for result in results {
        let Some((id, session_dir, persistent)) = result? else {
            continue;
        };
        if !remove_purged_session_dir(&state, &id, session_dir).await {
            continue;
        }
        if persistent {
            if let Some(key) = persistent_registry_key_for_route_id(&state, &id) {
                state
                    .off_worker(move |state| {
                        let _ = state.forget_persistent_entry(&key);
                    })
                    .await?;
            }
        }
        if persistent {
            persistent_purged += 1;
        } else {
            ephemeral_purged += 1;
        }
    }

    // Default purge removes stopped defunct persistent VMs. `--all` broadens
    // that to every stopped persistent VM after CLI confirmation.
    let stopped_names: Vec<String> = {
        let registry = state.persistent_registry.lock().unwrap();
        let instances = state.instances.lock().unwrap();
        registry
            .list()
            .filter(|e| !instances.contains_key(&persistent_entry_vm_id(e)))
            .filter(|e| payload.all || e.defunct)
            .map(|e| e.name.clone())
            .collect()
    };
    for name in &stopped_names {
        let entry = {
            let registry = state.persistent_registry.lock().unwrap();
            registry
                .get(name)
                .map(|e| (persistent_entry_vm_id(e), e.session_dir.clone()))
        };
        let Some((vm_id, session_dir)) = entry else {
            continue;
        };
        if !remove_purged_session_dir(&state, &vm_id, session_dir).await {
            continue;
        }
        let stopped_name = name.clone();
        state
            .off_worker(move |state| {
                let _ = state.forget_persistent_entry(&stopped_name);
            })
            .await?;
        persistent_purged += 1;
    }

    let purged = ephemeral_purged + persistent_purged;
    Ok(Json(PurgeResponse {
        purged,
        persistent_purged,
        ephemeral_purged,
    }))
}
