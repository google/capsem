//! What a killed service leaves of a saved sandbox it was still making.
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
}

#[cfg(test)]
mod tests;
