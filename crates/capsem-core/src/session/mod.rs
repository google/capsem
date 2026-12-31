//! Session management: unique session IDs, overlays, workspaces, and lifecycle.

mod clone;
mod image_share;
mod logs;
mod maintenance;
mod overlay;
mod spawn_identity;
pub mod spawn_owner;
mod terminal_checkpoint;
mod workspace;

#[cfg(test)]
mod tests;

pub use capsem_logger::{epoch_to_iso, generate_session_id, is_valid_session_id, now_iso};
pub use clone::{clone_file, clone_sandbox_files, clone_sandbox_state};
pub(crate) use image_share::LAUNCH_CONTROL_LIMIT;
pub use image_share::{
    carry_image_share, clear_image_share, image_share_blobs, image_share_path, prepare_image_share,
    publish_image_share, publish_launch_control, IMAGE_SHARE_DIR, IMAGE_SHARE_TAG,
};
pub use logs::{
    prepare_session_logs, read_session_serial_log, read_session_serial_tail, read_session_transcript, SessionLogs,
};
pub use maintenance::*;
pub use overlay::{
    adopt_system_overlay, open_system_overlay, system_overlay_image_path, system_overlay_metadata, SYSTEM_OVERLAY_DIR,
    SYSTEM_OVERLAY_IMAGE,
};
pub use spawn_identity::publish as publish_contained_private;
pub use spawn_identity::{read_spawn_identity, write_spawn_identity};
pub use terminal_checkpoint::TerminalCheckpointStore;
pub use workspace::{open_workspace, WORKSPACE_DIR};

/// Host-only mutable state retained by the VM owner after confinement.
pub const OWNER_STATE_DIR: &str = "owner";

/// Where the VM owner records that the guest finished booting.
///
/// The owner empties it before each boot and writes to it after the guest
/// handshake. Workloads start later than that, so once it is written nothing
/// they print on the console can pass for a failed boot.
pub fn boot_completed_path(session_dir: &std::path::Path) -> std::path::PathBuf {
    session_dir.join(OWNER_STATE_DIR).join("boot-completed")
}

pub fn prepare_owner_state_dir(session_dir: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    use std::ffi::OsStr;

    let root = capsem_foundation::unix::contained::ContainedDir::open_root(session_dir)?;
    root.descend_or_create(OsStr::new(OWNER_STATE_DIR), 0o700)?;
    Ok(session_dir.join(OWNER_STATE_DIR))
}

/// Distil a captured `process.log`/`serial.log` tail down to the one line
/// worth putting in front of a human.
///
/// A crashed boot's tail is dozens of lines of routine startup followed by
/// the error that ended it, so the last non-empty line is the cause. Callers
/// that have room for the whole tail (an HTTP error body, `capsem logs`)
/// should keep using it; this is for the single-line surfaces -- a
/// `service.log` entry, a `capsem list` row -- where the alternative has
/// historically been to log the fact of the crash and drop the reason.
///
/// The VM owner logs one JSON record per line, and its cleanup and background
/// work keep logging after the error. So the cause is the last line that is
/// either plain text (a panic, an exit error, a signal) or an error record;
/// routine records count only when there is nothing better. In a console, a
/// boot step that gave up says `FATAL:`, and the kernel panic that follows it
/// is only the consequence.
pub fn boot_failure_summary(tail: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;

    let mut lines = tail.lines().rev().map(str::trim);
    if let Some(fatal) = lines.find(|line| line.contains("FATAL:") && log_record_text(line).is_none()) {
        return Cow::Borrowed(fatal);
    }
    let mut routine = None;
    for line in tail.lines().rev().map(str::trim).filter(|line| !line.is_empty()) {
        if line.starts_with("Kernel Offset:") || line.starts_with("---[ end Kernel panic") {
            continue;
        }
        let Some((is_error, text)) = log_record_text(line) else {
            return Cow::Borrowed(line);
        };
        if is_error {
            return Cow::Owned(text);
        }
        routine.get_or_insert(text);
    }
    routine.map_or(Cow::Borrowed("(log empty)"), Cow::Owned)
}

/// The parts of a JSON log record a human needs.
#[derive(serde::Deserialize)]
struct LogRecord {
    level: String,
    fields: LogFields,
}

#[derive(serde::Deserialize)]
struct LogFields {
    message: Option<String>,
    error: Option<String>,
    reason: Option<String>,
}

/// Whether a JSON log record is an error, and what it says to a human.
fn log_record_text(line: &str) -> Option<(bool, String)> {
    let LogRecord { level, fields } = serde_json::from_str(line).ok()?;
    let text: Vec<String> = [fields.message, fields.error.or(fields.reason)]
        .into_iter()
        .flatten()
        .collect();
    Some((level == "ERROR", text.join(": ")))
}
