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

pub fn prepare_owner_state_dir(session_dir: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    use std::ffi::OsStr;

    let root = capsem_foundation::unix::contained::ContainedDir::open_root(session_dir)?;
    root.descend_or_create(OsStr::new(OWNER_STATE_DIR), 0o700)?;
    Ok(session_dir.join(OWNER_STATE_DIR))
}

/// Host-written record that the current boot reached the guest handshake.
///
/// The console log cannot prove a boot failed: it also carries whatever a
/// workload prints, so an exact panic signature in it may be guest output
/// rather than a panic. This record lives in the owner state directory,
/// which is never shared with the guest, so only the VM owner can write it.
/// The owner empties it before each boot and fills it once the boot
/// completes; a non-empty record therefore means the latest boot finished,
/// whatever the guest printed along the way.
pub const BOOT_COMPLETED_FILE: &str = "boot-completed";

/// Empty the completed-boot record for a new boot and return the held file,
/// so the confined owner can fill it without reopening any path.
pub fn prepare_boot_witness(session_dir: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::ffi::OsStr;
    use std::os::fd::AsFd;

    use capsem_foundation::unix::contained::{ContainedDir, ContainedOpenOptions};

    let root = ContainedDir::open_root(session_dir)?;
    let owner = root.descend_or_create(OsStr::new(OWNER_STATE_DIR), 0o700)?;
    owner.validate_private()?;
    let file = owner.open_single_link_file(
        OsStr::new(BOOT_COMPLETED_FILE),
        ContainedOpenOptions::write_create_truncate(0o600),
    )?;
    capsem_foundation::unix::fs::set_mode(file.as_fd(), 0o600)?;
    file.sync_data()?;
    Ok(file)
}

/// Mark the current boot completed in the record from
/// [`prepare_boot_witness`].
pub fn record_boot_completed(witness: &mut std::fs::File) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};

    witness.seek(SeekFrom::Start(0))?;
    witness.write_all(b"completed\n")?;
    witness.sync_data()
}

/// Whether the latest boot completed, per the owner's record. A missing or
/// unreadable record answers no, leaving callers to judge the boot log.
pub fn boot_completed(session_dir: &std::path::Path) -> bool {
    use std::ffi::OsStr;

    use capsem_foundation::unix::contained::{ContainedDir, ContainedOpenOptions};

    let Ok(root) = ContainedDir::open_root(session_dir) else {
        return false;
    };
    let Ok(owner) = root.descend(OsStr::new(OWNER_STATE_DIR)) else {
        return false;
    };
    owner
        .open_single_link_file(OsStr::new(BOOT_COMPLETED_FILE), ContainedOpenOptions::read_only())
        .and_then(|file| file.metadata())
        .is_ok_and(|metadata| metadata.len() > 0)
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
pub fn boot_failure_summary(tail: &str) -> &str {
    tail.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("(log empty)")
}
