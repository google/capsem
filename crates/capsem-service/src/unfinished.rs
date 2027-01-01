//! What a killed service leaves behind, found again by the next one.
//!
//! A new saved sandbox gets its directory first and its registry entry last,
//! because copying a fork takes time. A record written before the directory
//! lets the next start tell a copy nobody finished from a sandbox: only a
//! recorded directory without an entry is ever removed.

use crate::*;

pub(crate) struct Unfinished {
    record: PathBuf,
    directory: PathBuf,
}

impl Unfinished {
    /// The registry has the sandbox now.
    pub(crate) fn finish(self) {
        remove_record(&self.record);
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        // A failure that removed its own directory leaves nothing to find.
        if !self.directory.exists() {
            remove_record(&self.record);
        }
    }
}

fn remove_record(record: &StdPath) {
    if let Err(error) = std::fs::remove_file(record) {
        if error.kind() != std::io::ErrorKind::NotFound {
            warn!(record = %record.display(), %error, "could not remove the record of an unfinished sandbox");
        }
    }
}

impl ServiceState {
    fn unfinished_dir(&self) -> PathBuf {
        self.run_dir.join("unfinished")
    }

    /// Call before creating `persistent/<id>`.
    pub(crate) fn begin_saved_sandbox(&self, id: &str) -> std::io::Result<Unfinished> {
        let records = self.unfinished_dir();
        std::fs::create_dir_all(&records)?;
        let record = records.join(id);
        std::fs::write(&record, b"")?;
        Ok(Unfinished {
            record,
            directory: self.run_dir.join("persistent").join(id),
        })
    }

    /// Remove what an earlier service began and never registered. Runs at
    /// startup, once no process of that service is left to write there.
    pub(crate) fn remove_unfinished_sandboxes(&self) {
        let Ok(records) = std::fs::read_dir(self.unfinished_dir()) else {
            return;
        };
        for record in records.flatten() {
            let Some(id) = record.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let registered = self
                .persistent_registry
                .lock()
                .unwrap()
                .data
                .vms
                .values()
                .any(|entry| persistent_entry_vm_id(entry) == id);
            if !registered {
                let directory = self.run_dir.join("persistent").join(&id);
                if directory.exists() {
                    if let Err(error) = self.delete_session_dir(&directory) {
                        warn!(id, %error, "could not remove an unfinished sandbox");
                        continue;
                    }
                    info!(id, "removed a sandbox an earlier service never finished making");
                }
            }
            remove_record(&record.path());
        }
    }

    /// A temporary sandbox ends with its service. One whose service was killed
    /// kept its disk under `sessions/`, unlisted, for good: keep it as the
    /// evidence of a failed session instead, which expires. Runs at startup,
    /// before any sandbox of this service exists.
    pub(crate) async fn retire_lost_sandboxes(self: &Arc<Self>) {
        let Some(recovering) = self.managed.recovering_vm_ids().await else {
            return;
        };
        let retired = self
            .off_worker(move |state| state.retire_lost_sandboxes_except(&recovering))
            .await;
        if let Err(error) = retired {
            warn!(error = %error.body.error, "lost sandbox cleanup interrupted");
        }
    }

    fn retire_lost_sandboxes_except(&self, recovering: &std::collections::HashSet<String>) {
        let Ok(entries) = std::fs::read_dir(self.run_dir.join("sessions")) else {
            return;
        };
        for entry in entries.flatten() {
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let named_by_capsem = uuid::Uuid::parse_str(&id).is_ok()
                || id
                    .strip_prefix("proxy-")
                    .is_some_and(|proxy| uuid::Uuid::parse_str(proxy).is_ok());
            if !named_by_capsem || recovering.contains(&id) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            // A sandbox saved while it ran may still live here.
            let saved =
                self.persistent_registry.lock().unwrap().data.vms.values().any(|vm| {
                    persistent_entry_vm_id(vm) == id || vm.session_dir.file_name() == Some(&entry.file_name())
                });
            if !saved {
                warn!(id, "found a temporary sandbox whose service was killed");
                let _ = self.preserve_failed_session_dir(&entry.path(), &id);
            }
        }
    }
}

#[cfg(test)]
mod tests;
