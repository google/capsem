//! Child-process reapers that own instance and persistent-registry cleanup.

use super::*;
mod retirement;
pub(crate) use retirement::{Registration, Retirements};

pub(super) fn kill_and_reap(
    mut child: tokio::process::Child,
    mut retirement: Registration,
) -> tokio::task::JoinHandle<()> {
    let _ = child.start_kill();
    tokio::spawn(async move {
        if retirement.wait_child(&mut child).await.is_ok() {
            retirement.complete();
        }
    })
}

/// The one child reaper: every `capsem-process` exit, from a fresh provision
/// or a resume, passes through here. The resume path used to have its own
/// that removed the instance and nothing else, so a resumed persistent VM
/// that suspended again was never marked suspended and one that crashed never
/// recorded why.
pub(super) fn spawn_exit_reaper(
    mut child: tokio::process::Child,
    id: String,
    name: String,
    state: Arc<ServiceState>,
    uds_path: PathBuf,
    session_dir: PathBuf,
    mut retirement: Registration,
) -> tokio::task::JoinHandle<()> {
    let pid = child.id();
    // Registration precedes this call. Retain the spawn identity before the
    // task can be delayed across an exit/replacement or PID reuse.
    let generation = retirement.generation();
    tokio::spawn(async move {
        let Ok((exit_status, current)) = retirement
            .wait_child_before_reap(&mut child, || {
                state
                    .connections
                    .fence_runtime(&id, generation, capsem_credentials::GrantStopPolicy::Preserve);
                let instances = state.instances.lock().unwrap();
                let current = instances
                    .get(&id)
                    .is_none_or(|instance| instance.generation == generation);
                if let Some(instance) = instances.get(&id).filter(|instance| instance.generation == generation) {
                    instance.authority.revoke();
                }
                drop(instances);
                state
                    .approvals
                    .retire(&capsem_core::security_engine::approval::ApprovalBinding {
                        session_id: id.clone(),
                        generation,
                    });
                if current {
                    state.remove_proxy_worker(&id, generation);
                }
                current
            })
            .await
        else {
            return;
        };
        if let Err(error) = state
            .approvals
            .finish(&capsem_core::security_engine::approval::ApprovalBinding {
                session_id: id.clone(),
                generation,
            })
            .await
        {
            warn!(id, %error, "approval producer retirement remains unconfirmed");
            return;
        }
        if !current {
            retirement.complete();
            return;
        }
        info!(id, ?exit_status, "capsem-process exited, cleaning up");
        // Even a delayed reaper must fence its exact old runtime. A resumed
        // replacement may already own the map, but never owns these handles.
        state
            .connections
            .fence_runtime(&id, generation, capsem_credentials::GrantStopPolicy::Preserve);

        // Native wait is positive exit authority. Persist the fenced receipt
        // before moving a named session, so a later host boot can reprepare
        // a new generation without interpreting an old numeric PID.
        let receipt_id = id.clone();
        let receipt_dir = session_dir.clone();
        let receipt = state
            .off_worker(move |state| {
                let binding = capsem_core::managed_sessions::VmBinding::new(receipt_id, generation)?;
                state.persist_native_exit(&receipt_dir, &binding, false)
            })
            .await;
        match receipt {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(id, %error, "durable native exit receipt remains unconfirmed"),
            Err(error) => {
                warn!(id, error = %error.body.error, "native exit receipt worker interrupted")
            }
        }

        // An ephemeral VM's removal from the instances map below is the
        // trigger for preserve_failed_session_dir; if `removed` is Some, the
        // child exited without an explicit service-side shutdown removing it.
        // A clean process exit is a graceful shutdown regardless of whether
        // the guest or service initiated it; anything else is a crash.
        let removed = {
            let mut instances = state.instances.lock().unwrap();
            if instances
                .get(&id)
                .is_some_and(|instance| Some(instance.pid) != pid || instance.generation != generation)
            {
                // A later launch may already own this session. Its registry,
                // DB and sockets are not owned by this delayed reaper.
                tracing::debug!(
                    id,
                    ?pid,
                    "replacement process owns session; skipping stale exit cleanup"
                );
                retirement.complete();
                return;
            }
            instances.remove(&id)
        };
        if let Some(info) = &removed {
            info.authority.revoke();
            state.remove_proxy_worker(&id, generation);
            // The VM is gone: a container setup for it has nothing left to do.
            let policy = connection_routes::lifecycle::stop_policy(info.persistent, true);
            if let Err(error) = state.connections.stop_runtime(&id, generation, policy).await {
                warn!(id, error = %error.body.error, "exited session credential metadata remains pending");
            }
            state.containers.cancel_and_wait(&id).await;
        }
        // Publish the exit before waiting: restore holds the write guard
        // while readiness polls this registry to detect a crashed child.
        // Filesystem/DB cleanup must not overlap the replacement's launch.
        let _lifecycle_guard = state.lifecycle.share(&[&id]).await;
        if state.instances.lock().unwrap().contains_key(&id) {
            tracing::debug!(
                id,
                "session replaced while exit cleanup waited; leaving replacement intact"
            );
            retirement.complete();
            return;
        }
        state.unregister_session_db_handle(&id);
        if removed.is_some() {
            // Nobody else stops the ledger worker of a VM that exited on its
            // own. It holds the database by path, and the session may move.
            if let Err(error) = state.ledger_workers.shutdown(&id).await {
                warn!(id, %error, "failed to stop the ledger worker of an exited session");
            }
        }
        // A sandbox saved while it ran was renamed after this reaper started.
        let name = crate::vm_lifecycle::persistent_registry_key_for_route_id(&state, &id).unwrap_or(name);
        // A session persisted while it ran still lives under sessions/; now
        // that nothing holds it by path, move it home. The bookkeeping below
        // looks for the checkpoint and the process log where the dir is now.
        let session_dir = {
            let settle_state = Arc::clone(&state);
            let settle_name = name.clone();
            let settle_id = id.clone();
            let exited_dir = session_dir.clone();
            tokio::task::spawn_blocking(move || {
                crate::vm_lifecycle::settle_persistent_session_dir_for_vm(
                    &settle_state,
                    &settle_name,
                    &settle_id,
                    &exited_dir,
                )
            })
            .await
            .unwrap_or(session_dir)
        };
        let clean_exit = exit_status.success();
        let unexpected_exit = removed.is_some() && !clean_exit;
        if removed.is_some() {
            let status = if clean_exit { "stopped" } else { "crashed" };
            if let Err(error) = state.record_host_session_stopped(&id, status, None, true).await {
                error!(
                    id,
                    status,
                    error = %error,
                    "failed to record the session stop in the host ledger after child exit"
                );
            }
        }

        let exited_id = id.clone();
        let exited_dir = session_dir.clone();
        if let Err(error) = state
            .off_worker(move |state| {
                state.record_persistent_exit(&exited_id, &name, &exited_dir, unexpected_exit.then_some(exit_status))
            })
            .await
        {
            warn!(id, error = %error.body.error, "persistent exit record worker interrupted");
        }

        // Preserve ephemeral crash evidence for `capsem logs`; successful or
        // explicitly owned shutdowns need no post-mortem copy.
        if let Some(info) = removed {
            if unexpected_exit {
                tracing::warn!(id, ?exit_status, "child exited unexpectedly, preserving session dir");
                if !info.persistent {
                    let failed_id = id.clone();
                    let preserved = state
                        .off_worker(move |state| state.preserve_failed_session_dir(&info.session_dir, &failed_id))
                        .await;
                    if let Err(error) = preserved {
                        warn!(id, error = %error.body.error, "failed session preservation worker interrupted");
                    }
                }
            } else {
                tracing::info!(id, "child exited cleanly (guest-initiated shutdown)");
                if !info.persistent {
                    let session_dir = info.session_dir.clone();
                    match state
                        .off_worker(move |state| state.delete_session_dir(&session_dir))
                        .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => warn!(id, %error, "clean ephemeral session cleanup failed"),
                        Err(error) => warn!(id, error = %error.body.error, "clean ephemeral cleanup worker failed"),
                    }
                }
            }
        } else {
            tracing::debug!(id, "child exited after explicit service-side shutdown");
        }
        let _ = std::fs::remove_file(&uds_path);
        let _ = std::fs::remove_file(uds_path.with_extension("ready"));
        retirement.complete();
    })
}

impl ServiceState {
    /// Record in the registry how a persistent VM's process ended.
    ///
    /// A checkpoint is registry truth only after save_state + fsync wrote the
    /// completion marker; a bare checkpoint may be a failed suspend.
    ///
    /// A crash alone does not make a VM defunct: that state refuses every
    /// later start and offers the session to a plain purge, and an owner
    /// killed from outside leaves a sound disk. Only a boot log that proves
    /// the VM cannot start does; any other crash leaves it stopped, with the
    /// reason in `last_error`.
    fn record_persistent_exit(
        &self,
        id: &str,
        name: &str,
        session_dir: &StdPath,
        unexpected_exit: Option<std::process::ExitStatus>,
    ) {
        let mut registry = self.persistent_registry.lock().unwrap();
        let Some(entry) = registry
            .data
            .vms
            .get_mut(name)
            .filter(|entry| persistent_entry_vm_id(entry) == id)
        else {
            return;
        };
        let checkpoint_path = session_dir.join(RESUME_CHECKPOINT_NAME);
        entry.suspended = checkpoint_path.exists() && checkpoint_complete_path(&checkpoint_path).exists();
        entry.checkpoint_path = entry.suspended.then(|| RESUME_CHECKPOINT_NAME.to_string());
        entry.defunct = false;
        entry.last_error = None;
        if entry.suspended {
            info!(id, "Checkpoint file found, marking VM as suspended");
        } else if let Some(exit_status) = unexpected_exit {
            let fatal = read_boot_failure_tail(session_dir);
            entry.defunct = fatal.is_some();
            let tail = fatal.unwrap_or_else(|| {
                let tail = read_process_log_tail(session_dir, 20);
                // An owner that was killed left no last words of its own.
                match std::os::unix::process::ExitStatusExt::signal(&exit_status) {
                    Some(_) => format!("{tail}\nthe VM owner was killed ({exit_status})"),
                    None => tail,
                }
            });
            warn!(
                id,
                defunct = entry.defunct,
                cause = %capsem_core::session::boot_failure_summary(&tail),
                "persistent VM exited unexpectedly"
            );
            entry.last_error = Some(tail);
        }
        if let Err(error) = registry.save() {
            error!(id, error = %error, "failed to save persistent registry");
        }
    }
}
