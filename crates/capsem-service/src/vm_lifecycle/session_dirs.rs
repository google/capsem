use super::*;

/// Claim `entry.name` and register the session where it currently lives, as
/// one step under the registry lock.
///
/// The directory is not moved here. A running capsem-process holds its
/// session directory by path -- the VirtioFS workspace and every lazily
/// opened session.db reader name `sessions/<id>/...` -- so renaming it under a
/// live process left them failing until the next restart. The
/// move to `persistent/<id>` is [`settle_persistent_session_dir`], run once
/// the process has exited.
///
/// Blocking (the registry saves to disk): call from `spawn_blocking`.
///
/// The running instance `generation` becomes persistent in the same step,
/// before the registry is written. A stop, purge or exit claims that record,
/// so it either finds the sandbox saved and keeps its files, or has claimed it
/// already and the save is refused: never "saved" over files being deleted.
pub(crate) fn claim_persistent_name(
    state: &ServiceState,
    entry: PersistentVmEntry,
    generation: uuid::Uuid,
) -> Result<(), AppError> {
    let (id, name) = (entry.id.clone(), entry.name.clone());
    let registry = state.persistent_registry.lock().unwrap();
    if registry.contains(&name) {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            format!("persistent VM \"{name}\" already exists"),
        ));
    }
    if registry.list().any(|known| known.id == id) {
        return Err(AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("persistent VM id \"{id}\" already exists"),
        ));
    }
    let Some(former_name) = state.rename_instance(&id, generation, &name, true) else {
        return Err(AppError::vm_not_found(&id));
    };
    registry.register(entry).map_err(|error| {
        take_back_name(state, &id, generation, &name, &former_name);
        AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
    })
}

/// Undo a claim the disk refused, so the caller can try again. A stop that
/// claimed the sandbox as saved meanwhile has kept its files; then the entry
/// stays to name them.
fn take_back_name(state: &ServiceState, id: &str, generation: uuid::Uuid, name: &str, former_name: &str) {
    let mut registry = state.persistent_registry.lock().unwrap();
    if state.rename_instance(id, generation, former_name, false).is_some() {
        registry.data.vms.remove(name);
    }
}

/// Where `id`'s files are now. `observed` was read before its process exited,
/// and the exit moves a sandbox that was saved while it ran.
pub(super) fn current_session_dir(state: &ServiceState, id: &str, observed: PathBuf) -> PathBuf {
    find_persistent_entry_by_route_id(state, id).map_or(observed, |entry| entry.session_dir)
}

/// Move a persisted session that still lives where it ran to
/// `persistent/<id>`, and point its registry entry there. Returns the
/// directory the session is in afterwards: the new one on success, the one
/// it was given when there is nothing to move or the move failed.
///
/// Called by the exit reaper for every child and by resume before it spawns,
/// so a process is never launched from a directory a pending reaper is about
/// to rename. Both take the registry lock, which serializes the two. A
/// failed move is logged and the entry keeps naming the live directory; the
/// session stays reachable instead of vanishing.
///
/// Blocking: call from `spawn_blocking` on the async side.
pub(crate) fn settle_persistent_session_dir(state: &ServiceState, name: &str, exited_dir: &StdPath) -> PathBuf {
    settle_persistent_session_dir_checked(state, name, None, exited_dir)
}

pub(crate) fn settle_persistent_session_dir_for_vm(
    state: &ServiceState,
    name: &str,
    expected_vm_id: &str,
    exited_dir: &StdPath,
) -> PathBuf {
    settle_persistent_session_dir_checked(state, name, Some(expected_vm_id), exited_dir)
}

fn settle_persistent_session_dir_checked(
    state: &ServiceState,
    name: &str,
    expected_vm_id: Option<&str>,
    exited_dir: &StdPath,
) -> PathBuf {
    let persistent_root = state.run_dir.join("persistent");
    let (saved, from, to, vm_id) = {
        let mut registry = state.persistent_registry.lock().unwrap();
        let (from, vm_id) = match registry.get(name) {
            Some(entry) if expected_vm_id.is_some_and(|expected| persistent_entry_vm_id(entry) != expected) => {
                return exited_dir.to_path_buf();
            }
            Some(entry) if entry.session_dir.parent() == Some(persistent_root.as_path()) => {
                return entry.session_dir.clone();
            }
            Some(entry) => (entry.session_dir.clone(), entry.id.clone()),
            None => return exited_dir.to_path_buf(),
        };
        let to = persistent_root.join(&vm_id);
        let moved = std::fs::create_dir_all(&persistent_root).and_then(|()| std::fs::rename(&from, &to));
        if let Err(error) = moved {
            error!(
                vm_id,
                name,
                from = %from.display(),
                to = %to.display(),
                error = %error,
                "persisted session dir could not be moved under persistent/; it stays where it ran"
            );
            return from;
        }
        if let Some(entry) = registry.get_mut(name) {
            entry.session_dir = to.clone();
        }
        (registry.save(), from, to, vm_id)
    };
    if let Err(error) = saved {
        error!(vm_id, name, error = %error, "failed to save persistent registry after settling session dir");
    }
    info!(vm_id, name, from = %from.display(), to = %to.display(), "settled persisted session dir");
    to
}

/// Remove a purged session directory through the service's delete contract,
/// which refuses anything outside the run roots. Returns whether it is gone.
///
/// The registry is a JSON file under the user's home: a `session_dir` it
/// reports is data, not authority, and used to go straight to
/// `remove_dir_all`.
pub(super) async fn remove_purged_session_dir(state: &Arc<ServiceState>, vm_id: &str, session_dir: PathBuf) -> bool {
    let _deletion_guard = match connection_routes::lifecycle::deletion(state, vm_id).await {
        Ok(guard) => guard,
        Err(error) => {
            warn!(vm_id, error = %error.body.error, "purge credential retirement remains pending");
            return false;
        }
    };
    let session_dir = current_session_dir(state, vm_id, session_dir);
    state.unregister_session_db_handle(vm_id);
    if let Err(error) = state.ledger_workers.shutdown(vm_id).await {
        warn!(vm_id, error = %error, "purge could not stop the session ledger worker");
        return false;
    }
    let delete_state = Arc::clone(state);
    let dir = session_dir.clone();
    let outcome = tokio::task::spawn_blocking(move || delete_state.delete_session_dir(&dir)).await;
    let error = match outcome {
        Ok(Ok(())) => return true,
        Ok(Err(error)) => error.to_string(),
        Err(join_error) => format!("purge delete task failed: {join_error}"),
    };
    warn!(
        vm_id,
        session_dir = %session_dir.display(),
        error = %error,
        "purge refused to remove session dir; leaving its registry entry in place"
    );
    false
}
