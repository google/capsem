//! Why the service last failed to start, for the programs that cannot reach it.
//!
//! A detached service's stderr reaches nobody. Without this record the CLI
//! could only report a missing socket, never the damaged file behind it.

use std::path::Path;

const FILE: &str = "startup-failure.txt";
/// Enough for an error and its causes; a reader never prints more.
const MAX_BYTES: usize = 4096;

/// Keep `reason` for [`read`]. Best effort: the failure is also in the log.
pub fn record(run_dir: &Path, reason: &str) {
    let end = reason.floor_char_boundary(MAX_BYTES);
    if let Err(error) = crate::unix::fs::atomic_write_private(&run_dir.join(FILE), &reason.as_bytes()[..end]) {
        tracing::warn!(%error, "startup failure not recorded");
    }
}

/// Forget the last failure: a new start is under way.
pub fn clear(run_dir: &Path) {
    match std::fs::remove_file(run_dir.join(FILE)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(%error, "old startup failure not removed");
        }
        _ => {}
    }
}

/// The reason the last start failed, if the last start failed.
pub fn read(run_dir: &Path) -> Option<String> {
    let bytes = crate::unix::fs::read_regular_file_no_follow(&run_dir.join(FILE)).ok()?;
    let reason = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_BYTES)]);
    // An error can quote a damaged file, and this goes to a terminal.
    let printable: String = reason.chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    let printable = printable.trim();
    (!printable.is_empty()).then(|| printable.to_string())
}

#[cfg(test)]
mod tests;
