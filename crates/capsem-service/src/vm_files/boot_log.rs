//! Whether a session's last boot failed for good, judged from its logs.

use super::SESSION_LOG_TAIL_MAX_BYTES;

/// Whether a log tail proves the VM cannot start.
///
/// `serial.log` is guest-controlled console output: a detached workload's
/// stdout lands there, so any substring search lets guest output that
/// merely mentions a panic mark its own persistent VM defunct -- refused
/// every later start and deleted by a plain purge. Match the shape the
/// kernel and capsem-init actually emit instead: a panic at the start of
/// a line (after the kernel's optional timestamp), init's overlayfs
/// FATAL, or an overlayfs line carrying the stale/origin failure. A guest can
/// still print an exact line, so `read_boot_failure_tail` first asks whether
/// the owner recorded a completed boot.
pub(crate) fn is_boot_fatal_log_tail(tail: &str) -> bool {
    tail.lines().any(|line| {
        let line = line.trim_start();
        // Kernel printk prefix: "[   12.345678] Kernel panic - not syncing: ..."
        let line = match line.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
            Some((stamp, rest)) if stamp.trim().chars().all(|c| c.is_ascii_digit() || c == '.') => rest.trim_start(),
            _ => line,
        };
        let kernel_panic = line
            .strip_prefix("Kernel panic")
            .is_some_and(|rest| rest.is_empty() || !rest.starts_with(|c: char| c.is_alphanumeric()));
        let init_overlay_fatal =
            line.starts_with("[capsem-init] FATAL: overlayfs") || line.starts_with("FATAL: overlayfs");
        let overlay_failure = line.contains("overlayfs")
            && (line.contains("Stale file handle") || line.contains("failed to verify upper root origin"));
        kernel_panic || init_overlay_fatal || overlay_failure
    })
}

/// Last `n` lines of a session log stream.
///
/// Named for what it does rather than shadowing `telemetry::read_log_tail`,
/// which it now delegates to. The old local copy read the bare file name and
/// carried the same name as the shared reader, so it both lost rotated content
/// and made the crate look like it already used the shared one. `serial.log`
/// is written through `CappedLogWriter` and rotates, so the bare name holds
/// only the newest slice.
fn read_session_log_lines(session_dir: &std::path::Path, file_name: &str, n: usize) -> Option<String> {
    let content = if file_name == "serial.log" {
        let bytes = capsem_core::session::read_session_serial_tail(session_dir, SESSION_LOG_TAIL_MAX_BYTES).ok()??;
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        capsem_foundation::telemetry::read_log_tail(&session_dir.join(file_name), SESSION_LOG_TAIL_MAX_BYTES)?
    };
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(n);
    Some(lines[start..].join("\n"))
}

/// The end of the boot log, if it proves this VM cannot start.
pub(crate) fn read_boot_failure_tail(session_dir: &std::path::Path) -> Option<String> {
    // The console also carries what workloads print, so a guest that finished
    // booting cannot have its boot judged by it.
    if std::fs::metadata(capsem_core::session::boot_completed_path(session_dir)).is_ok_and(|proof| proof.len() > 0) {
        return None;
    }
    for file_name in ["serial.log", "process.log"] {
        let Some(tail) = read_session_log_lines(session_dir, file_name, 80) else {
            continue;
        };
        if is_boot_fatal_log_tail(&tail) {
            return Some(tail);
        }
    }
    None
}
