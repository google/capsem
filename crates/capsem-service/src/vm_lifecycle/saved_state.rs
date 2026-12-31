//! What the disk says about a saved session when the registry cannot be
//! trusted to: after the service itself was killed.
//!
//! The registry is written after the file changes it describes, so a service
//! killed in between leaves it one step behind. Every rule here is the one the
//! exit reaper applies while the service lives.

use super::*;
use std::ffi::OsStr;

/// A checkpoint counts only with its completion marker, which the VM owner
/// writes last, after the saved memory and the disk are both durable.
pub(crate) fn has_complete_checkpoint(session_dir: &StdPath) -> bool {
    let checkpoint = session_dir.join(RESUME_CHECKPOINT_NAME);
    checkpoint.is_file() && checkpoint_complete_path(&checkpoint).is_file()
}

/// Remove a checkpoint for good, marker first: a crash midway leaves one that
/// no longer counts.
pub(super) fn discard_checkpoint(session_dir: &StdPath) -> std::io::Result<()> {
    use capsem_foundation::unix::contained::ContainedDir;
    let checkpoint = session_dir.join(RESUME_CHECKPOINT_NAME);
    let marker = checkpoint_complete_path(&checkpoint);
    let owner = match ContainedDir::open_root(session_dir)?.descend(OsStr::new(capsem_core::session::OWNER_STATE_DIR)) {
        Ok(owner) => owner,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for path in [&marker, &checkpoint] {
        let Some(name) = path.file_name() else { continue };
        match owner.remove_non_directory(name) {
            Ok(()) => {
                info!(path = %path.display(), "discarded an unused checkpoint");
                owner.sync()?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

impl ServiceState {
    /// Bring every registry entry in line with its files. Runs once at
    /// startup, when no VM owner is alive. Blocking.
    pub(crate) fn reconcile_saved_sessions(&self) {
        let mut registry = self.persistent_registry.lock().unwrap();
        let mut changed = false;
        for entry in registry.data.vms.values_mut() {
            changed |= self.find_moved_session_dir(entry);
            changed |= reconcile_checkpoint(entry);
        }
        if !changed {
            return;
        }
        if let Err(error) = registry.save() {
            error!(%error, "failed to save persistent registry after startup reconciliation");
        }
    }

    /// A sandbox saved while it ran moves to `persistent/<id>` when it exits,
    /// before the registry names the new place.
    fn find_moved_session_dir(&self, entry: &mut PersistentVmEntry) -> bool {
        // Anything but a plain id could name a directory of someone else.
        if entry.session_dir.exists() || uuid::Uuid::parse_str(&entry.id).is_err() {
            return false;
        }
        let home = self.run_dir.join("persistent").join(&entry.id);
        if !std::fs::symlink_metadata(&home).is_ok_and(|found| found.is_dir()) {
            error!(name = entry.name, session_dir = %entry.session_dir.display(), "persistent VM has no session directory");
            return false;
        }
        info!(name = entry.name, session_dir = %home.display(), "found a session directory moved before a crash");
        entry.session_dir = home;
        true
    }
}

fn reconcile_checkpoint(entry: &mut PersistentVmEntry) -> bool {
    let complete = has_complete_checkpoint(&entry.session_dir);
    if entry.suspended == complete || entry.defunct || !entry.session_dir.exists() {
        return false;
    }
    if complete && !capsem_proto::warm_suspend_available() {
        // Nothing here can restore it, and the next start discards it.
        return false;
    }
    if complete {
        info!(
            name = entry.name,
            "a suspend finished as the service died; the VM is suspended"
        );
    } else {
        warn!(
            name = entry.name,
            "the saved memory is gone, used by a resume the service did not survive; the VM is stopped with its files"
        );
    }
    entry.suspended = complete;
    entry.checkpoint_path = complete.then(|| RESUME_CHECKPOINT_NAME.to_string());
    true
}

#[cfg(test)]
mod tests;
