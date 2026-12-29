pub mod agent_access;
pub mod auditfs;
pub mod container;
pub mod credential_broker;
pub mod environment;
pub mod fs_monitor;
pub mod host_disk;
pub mod host_state;
pub mod hypervisor;
pub mod managed_sessions;
#[macro_use]
pub mod macros;
pub mod mcp;
pub mod net;
pub mod pty_log;
pub mod security_engine;
pub mod service_uds;
pub mod session;
pub mod terminal;
#[cfg(test)]
pub(crate) mod test_support;
pub mod vm;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub use host_state::{validate_guest_msg, validate_host_msg, HostState, HostStateMachine, StateMachine, Transition};
pub use vm::boot::{
    boot_vm, create_net_state, create_net_state_with_policy, prepare_vm, read_control_msg, send_boot_config,
    write_control_msg, BootOptions, ControlFrameTooLarge, PreparedVm,
};
pub use vm::config::{GuestMetadataAuthority, VirtioFsShare, VmConfig};
pub use vm::registry::{SandboxInstance, SandboxNetworkState};
pub use vm::vsock::{self, CoalesceBuffer};
pub use vm::VmState;

// Hypervisor abstraction layer
pub use hypervisor::{Hypervisor, SerialConsole, VmHandle, VsockConnection};

#[cfg(target_os = "macos")]
pub use hypervisor::apple_vz::{is_main_thread, AppleVzHypervisor};

#[cfg(target_os = "linux")]
pub use hypervisor::kvm::KvmHypervisor;

/// The session subdirectory shared with the guest over VirtioFS.
pub const GUEST_SHARE_DIR: &str = "guest";

/// Create VirtioFS session directories for the single-share hybrid architecture.
///
/// The session_dir has two zones:
/// - `guest/` -- shared read-write with the VM via VirtioFS; the guest can
///   replace anything below it, so the host never follows a path into it
///   - `workspace/`        -- direct host-visible files for /root (AI workspace)
/// - Host-only (NOT shared with guest):
///   - `system/rootfs.img` -- sparse ext4 image for the overlayfs upper,
///     attached to the guest as a virtio-blk device (`/dev/vdb`); see
///     `session::adopt_system_overlay` for why it is not in the share
///   - `session.db`        -- telemetry database
///   - `serial.log`        -- terminal output log
///   - `checkpoint.vzsave` -- suspend checkpoint
///
/// The host creates a sparse `rootfs.img`. Linux VM launch clones a cached,
/// preformatted ext4 template before boot when `mke2fs` is available; the
/// guest keeps a first-boot formatting fallback for restored or
/// externally-created unformatted images. Forked sessions already have a
/// formatted image (cloned from their source).
pub fn create_virtiofs_session(session_dir: &Path, system_img_size_gb: u32) -> std::io::Result<()> {
    use capsem_foundation::unix::contained::{ContainedDir, ContainedOpenOptions};
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;

    std::fs::create_dir_all(session_dir)?;
    std::fs::set_permissions(session_dir, std::fs::Permissions::from_mode(0o700))?;
    session::adopt_system_overlay(session_dir)?;

    let root = ContainedDir::open_root(session_dir)?;
    root.walk_creating(Path::new(GUEST_SHARE_DIR).join("workspace").as_path(), 0o755)?;
    // Compat link so code using session_dir/workspace still works. The real
    // directory lives inside guest/, the only subtree shared with the VM.
    if root.entry_kind(OsStr::new("workspace"))?.is_none() {
        root.symlink(
            OsStr::new("workspace"),
            Path::new(GUEST_SHARE_DIR).join("workspace").as_os_str(),
        )?;
    }

    let system = root.descend(OsStr::new(session::SYSTEM_OVERLAY_DIR))?;
    match system.open_file(
        OsStr::new(session::SYSTEM_OVERLAY_IMAGE),
        ContainedOpenOptions::write_create_new(0o600),
    ) {
        Ok(file) => file.set_len(system_overlay_image_len(system_img_size_gb))?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

fn system_overlay_image_len(size_gb: u32) -> u64 {
    u64::from(size_gb) * 1024 * 1024 * 1024
}

/// Return true when a disk image already contains an ext4 superblock.
pub fn system_overlay_has_ext4_magic(path: &Path) -> std::io::Result<bool> {
    let mut file = std::fs::File::open(path)?;
    let mut magic = [0_u8; 2];
    file.seek(SeekFrom::Start(1080))?;
    match file.read_exact(&mut magic) {
        Ok(()) => Ok(magic == [0x53, 0xef]),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(target_os = "linux")]
fn system_overlay_matches(path: &Path, size_gb: u32) -> std::io::Result<bool> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.len() == system_overlay_image_len(size_gb) => system_overlay_has_ext4_magic(path),
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Format the system overlay image as ext4 on Linux before guest boot.
///
/// This keeps first-boot overlay setup out of the VM boot critical path while
/// preserving the guest-side fallback for images created on hosts without
/// e2fsprogs.
#[cfg(target_os = "linux")]
pub fn preformat_system_overlay_image_if_needed(path: &Path) -> std::io::Result<bool> {
    if system_overlay_has_ext4_magic(path)? {
        return Ok(false);
    }

    let mke2fs = if Path::new("/usr/sbin/mke2fs").exists() {
        "/usr/sbin/mke2fs"
    } else {
        "mke2fs"
    };
    let output = std::process::Command::new(mke2fs)
        .arg("-F")
        .arg("-t")
        .arg("ext4")
        .arg("-m")
        .arg("0")
        .arg("-E")
        .arg("lazy_itable_init=1,lazy_journal_init=1")
        .arg("-J")
        .arg("size=4")
        .arg("-L")
        .arg("system")
        .arg("-q")
        .arg(path)
        .output()?;

    if output.status.success() {
        return Ok(true);
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(std::io::Error::other(format!(
        "mke2fs failed for {}: status={} stderr={}",
        path.display(),
        output.status,
        stderr.trim()
    )))
}

#[cfg(not(target_os = "linux"))]
pub fn preformat_system_overlay_image_if_needed(_path: &Path) -> std::io::Result<bool> {
    Ok(false)
}

/// Return the run-dir cache path for preformatted system overlay templates.
pub fn system_overlay_template_path(run_dir: &Path, size_gb: u32) -> PathBuf {
    run_dir
        .join("system-overlays")
        .join(format!("rootfs-ext4-{size_gb}g.img"))
}

/// Derive the shared run-dir template path from a VM session directory.
pub fn system_overlay_template_path_for_session(session_dir: &Path, size_gb: u32) -> PathBuf {
    let run_dir = session_dir
        .parent()
        .filter(|parent| {
            matches!(
                parent.file_name().and_then(|name| name.to_str()),
                Some("sessions" | "persistent")
            )
        })
        .and_then(Path::parent)
        .unwrap_or_else(|| session_dir.parent().unwrap_or(session_dir));
    system_overlay_template_path(run_dir, size_gb)
}

/// Ensure a reusable preformatted system overlay template exists.
#[cfg(target_os = "linux")]
pub fn ensure_preformatted_system_overlay_template(template_path: &Path, size_gb: u32) -> std::io::Result<bool> {
    if system_overlay_matches(template_path, size_gb)? {
        return Ok(false);
    }

    if let Some(parent) = template_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let tmp_path = template_path.with_extension(format!(
        "tmp.{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_file(&tmp_path);
    create_scratch_disk(&tmp_path, size_gb)?;
    preformat_system_overlay_image_if_needed(&tmp_path)?;

    if system_overlay_matches(template_path, size_gb)? {
        let _ = std::fs::remove_file(&tmp_path);
        return Ok(false);
    }

    std::fs::rename(&tmp_path, template_path)?;
    Ok(true)
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_preformatted_system_overlay_template(_template_path: &Path, _size_gb: u32) -> std::io::Result<bool> {
    Ok(false)
}

/// Clone a cached preformatted system overlay into a session image.
#[cfg(target_os = "linux")]
pub fn preformat_system_overlay_image_from_template_if_needed(
    path: &Path,
    template_path: &Path,
    size_gb: u32,
) -> std::io::Result<bool> {
    // Any formatted disk is a session's own, so its size does not matter: an
    // image from the template would replace everything it holds.
    match system_overlay_has_ext4_magic(path) {
        Ok(true) => return Ok(false),
        Ok(false) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    ensure_preformatted_system_overlay_template(template_path, size_gb)?;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_path = path.with_extension(format!(
        "tmp.{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_file(&tmp_path);
    session::clone_file(template_path, &tmp_path)?;
    std::fs::rename(&tmp_path, path)?;

    if !system_overlay_matches(path, size_gb)? {
        return Err(std::io::Error::other(format!(
            "cloned system overlay image {} does not match {} GiB ext4 template {}",
            path.display(),
            size_gb,
            template_path.display()
        )));
    }

    Ok(true)
}

#[cfg(not(target_os = "linux"))]
pub fn preformat_system_overlay_image_from_template_if_needed(
    path: &Path,
    _template_path: &Path,
    _size_gb: u32,
) -> std::io::Result<bool> {
    preformat_system_overlay_image_if_needed(path)
}

/// Return the guest-visible VirtioFS share path within a session directory.
pub fn guest_share_dir(session_dir: &Path) -> std::path::PathBuf {
    session_dir.join(GUEST_SHARE_DIR)
}

/// Create a sparse scratch disk image file.
///
/// The file is created with the given size using `set_len` (sparse -- doesn't
/// allocate actual disk space until written). Permissions are set to 0600 to
/// prevent other host users from reading scratch data.
///
/// The guest formats this disk at boot (ext4, no journal).
pub fn create_scratch_disk(path: &Path, size_gb: u32) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.set_len(system_overlay_image_len(size_gb))?;
    Ok(())
}

#[cfg(test)]
mod tests;
