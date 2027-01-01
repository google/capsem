use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use thiserror::Error;
use tracing::debug_span;

const MIN_CPU: u32 = 1;
const MAX_CPU: u32 = 8;
const MIN_RAM: u64 = 256 * 1024 * 1024; // 256 MB
const MAX_RAM: u64 = 16 * 1024 * 1024 * 1024; // 16 GB

/// Every flag the guest kernel boots with, after the console.
///
/// - `root=/dev/vda ro`: the rootfs is the read-only system image.
/// - `loglevel=4 quiet`: kernel warnings and errors still reach the serial
///   console the test fixtures keep. At `loglevel=1` a guest whose every
///   VSOCK link ended in one millisecond left a console that said nothing.
/// - `init_on_alloc=0 init_on_free=0`: guest heap wiping is disabled, including
///   kernels with allocation wiping enabled by default. Fresh host memory is
///   already zero-initialized; guest boot must not eagerly touch all VM RAM.
/// - `slab_nomerge`: every slab cache stays separate, so an overflow in one
///   object type cannot reach objects of another merged into its cache.
/// - `page_alloc.shuffle=1`: page allocation order is randomized.
/// - `oops=panic`: a kernel oops ends the VM instead of leaving it running on
///   a kernel in an unknown state, where a failed exploit could be retried.
/// - `random.trust_cpu=1`: the CPU's RNG seeds the pool at boot.
/// - `audit=1 audit_backlog_limit=8192`: the kernel keeps the records of
///   commands that run while the recorder is away, about a thousand of them.
///   Without `audit=1` it drops them and does not even count them as lost.
macro_rules! guest_kernel_flags {
    () => {
        "root=/dev/vda ro loglevel=4 quiet init_on_alloc=0 init_on_free=0 slab_nomerge \
         page_alloc.shuffle=1 oops=panic random.trust_cpu=1 \
         audit=1 audit_backlog_limit=8192"
    };
}

/// The guest kernel command line: the one every Capsem VM boots with.
///
/// `panic=-1 reboot=t`: a panic resets the VM at once, by triple fault, which
/// is what KVM reports to the owner. Without it a panicked guest spins its
/// vCPU forever and the sandbox still looks alive.
#[cfg(target_arch = "x86_64")]
// 2048 two-KiB slabs: 4 MiB initially, with CONFIG_SWIOTLB_DYNAMIC growth.
// The x86 guest's 64-bit VirtIO devices normally need no bouncing.
pub const KERNEL_CMDLINE: &str = concat!("console=ttyS0 swiotlb=2048 panic=-1 reboot=t ", guest_kernel_flags!());
/// The guest kernel command line: the one every Capsem VM boots with.
#[cfg(not(target_arch = "x86_64"))]
pub const KERNEL_CMDLINE: &str = concat!("console=hvc0 ", guest_kernel_flags!());

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cpu count {0} out of range [{MIN_CPU}, {MAX_CPU}]")]
    CpuOutOfRange(u32),
    #[error("ram {0} bytes out of range [{MIN_RAM}, {MAX_RAM}]")]
    RamOutOfRange(u64),
    #[error("kernel path does not exist: {0}")]
    MissingKernel(PathBuf),
    #[error("initrd path does not exist: {0}")]
    MissingInitrd(PathBuf),
    #[error("disk path does not exist: {0}")]
    MissingDisk(PathBuf),
    #[error("hash mismatch for {0}: expected {1}, got {2}")]
    HashMismatch(String, String, String),
    #[error("expected hash for {0} names unsupported algorithm {1:?}; boot verifies blake3")]
    UnsupportedHashAlgorithm(String, String),
    #[error("failed to read file for hashing: {0}")]
    Io(#[from] std::io::Error),
    #[error("VirtioFS share directory does not exist: {0}")]
    MissingVirtioFsDir(PathBuf),
    #[error("VirtioFS tag is invalid (must be 1-36 ASCII bytes): {0:?}")]
    InvalidVirtioFsTag(String),
    #[error("duplicate VirtioFS tag: {0:?}")]
    DuplicateVirtioFsTag(String),
    #[error("kernel architecture mismatch: {0}")]
    ArchMismatch(String),
}

/// Trusted authority for metadata operations a confined KVM owner cannot
/// safely perform itself.
pub trait GuestMetadataAuthority: Send + Sync {
    fn set_mode(&self, relative_path: &[u8], mode: u16) -> std::io::Result<()>;
    fn set_times(
        &self,
        relative_path: &[u8],
        atime: capsem_proto::upstream_grant::GuestFileTime,
        mtime: capsem_proto::upstream_grant::GuestFileTime,
    ) -> std::io::Result<()>;
}

/// A VirtioFS shared directory to expose to the guest via virtio-fs.
#[derive(Clone)]
pub struct VirtioFsShare {
    /// Mount tag visible in guest (e.g., "capsem"). Max 36 ASCII bytes.
    pub tag: String,
    /// Host directory to share.
    pub host_path: PathBuf,
    /// If true, guest cannot write to this share.
    pub read_only: bool,
    /// Coordinator broker for permission changes on a writable KVM share.
    pub metadata_authority: Option<Arc<dyn GuestMetadataAuthority>>,
    /// Host free space a guest may not write into. Enforced by the KVM
    /// VirtioFS server; Apple VZ serves the share itself, so there the
    /// service's disk watch is the only guard.
    pub disk_reserve: Option<crate::host_disk::DiskReserve>,
}

impl std::fmt::Debug for VirtioFsShare {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VirtioFsShare")
            .field("tag", &self.tag)
            .field("host_path", &self.host_path)
            .field("read_only", &self.read_only)
            .field("metadata_authority", &self.metadata_authority.is_some())
            .field("disk_reserve", &self.disk_reserve)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct VmConfig {
    pub cpu_count: u32,
    pub ram_bytes: u64,
    pub kernel_path: PathBuf,
    pub initrd_path: Option<PathBuf>,
    pub disk_path: Option<PathBuf>,
    pub scratch_disk_path: Option<PathBuf>,
    pub virtio_fs_shares: Vec<VirtioFsShare>,
    pub kernel_cmdline: String,
    pub expected_kernel_hash: Option<String>,
    pub expected_initrd_hash: Option<String>,
    pub checkpoint_path: Option<PathBuf>,
    pub expected_disk_hash: Option<String>,
    /// Sidecar file holding the persisted VZGenericMachineIdentifier bytes.
    /// Required for save/restore parity: VZ generates a fresh identifier on
    /// every VZGenericPlatformConfiguration unless explicitly set, and a
    /// mismatched identifier causes restoreMachineStateFromURL to fail with
    /// VZErrorRestore.
    pub machine_identifier_path: Option<PathBuf>,
    /// Append every byte from the VM serial console to this shared sink. It is
    /// attached before the VM is started/resumed so no post-resume output is
    /// dropped while a tokio broadcast subscriber is still scheduling.
    pub serial_log: Option<capsem_foundation::telemetry::SharedLogWriter>,
}

impl VmConfig {
    pub fn builder() -> VmConfigBuilder {
        VmConfigBuilder::default()
    }

    pub fn verify_hash(path: &Path, expected_hash: &str) -> Result<(), ConfigError> {
        VmConfigBuilder::verify_hash(path, expected_hash)
    }

    #[cfg(test)]
    fn hash_cache_path_in(path: &Path, root: &Path) -> PathBuf {
        root.join("asset-hash-cache")
            .join(VmConfigBuilder::hash_cache_name(path))
    }

    #[cfg(test)]
    fn verify_hash_in_cache_root(path: &Path, expected_hash: &str, root: &Path) -> Result<(), ConfigError> {
        VmConfigBuilder::verify_hash_in_cache_root(path, expected_hash, root)
    }
}

#[derive(Debug, Clone)]
pub struct VmConfigBuilder {
    cpu_count: u32,
    ram_bytes: u64,
    kernel_path: Option<PathBuf>,
    initrd_path: Option<PathBuf>,
    disk_path: Option<PathBuf>,
    scratch_disk_path: Option<PathBuf>,
    virtio_fs_shares: Vec<VirtioFsShare>,
    kernel_cmdline: String,
    expected_kernel_hash: Option<String>,
    expected_initrd_hash: Option<String>,
    checkpoint_path: Option<PathBuf>,
    expected_disk_hash: Option<String>,
    machine_identifier_path: Option<PathBuf>,
    serial_log_path: Option<PathBuf>,
}

impl Default for VmConfigBuilder {
    fn default() -> Self {
        Self {
            cpu_count: 4,
            ram_bytes: 4 * 1024 * 1024 * 1024, // 4 GB
            kernel_path: None,
            initrd_path: None,
            disk_path: None,
            scratch_disk_path: None,
            virtio_fs_shares: Vec::new(),
            kernel_cmdline: KERNEL_CMDLINE.to_string(),
            expected_kernel_hash: None,
            expected_initrd_hash: None,
            checkpoint_path: None,
            expected_disk_hash: None,
            machine_identifier_path: None,
            serial_log_path: None,
        }
    }
}

impl VmConfigBuilder {
    pub fn cpu_count(mut self, count: u32) -> Self {
        self.cpu_count = count;
        self
    }

    pub fn ram_bytes(mut self, bytes: u64) -> Self {
        self.ram_bytes = bytes;
        self
    }

    pub fn kernel_path(mut self, path: impl AsRef<Path>) -> Self {
        self.kernel_path = Some(path.as_ref().to_path_buf());
        self
    }

    pub fn initrd_path(mut self, path: impl AsRef<Path>) -> Self {
        self.initrd_path = Some(path.as_ref().to_path_buf());
        self
    }

    pub fn disk_path(mut self, path: impl AsRef<Path>) -> Self {
        self.disk_path = Some(path.as_ref().to_path_buf());
        self
    }

    pub fn scratch_disk_path(mut self, path: impl AsRef<Path>) -> Self {
        self.scratch_disk_path = Some(path.as_ref().to_path_buf());
        self
    }

    pub fn virtio_fs_share(mut self, tag: impl Into<String>, path: impl AsRef<Path>, read_only: bool) -> Self {
        self.virtio_fs_shares.push(VirtioFsShare {
            tag: tag.into(),
            host_path: path.as_ref().to_path_buf(),
            read_only,
            metadata_authority: None,
            disk_reserve: None,
        });
        self
    }

    pub fn virtio_fs_share_config(mut self, share: VirtioFsShare) -> Self {
        self.virtio_fs_shares.push(share);
        self
    }

    pub fn kernel_cmdline(mut self, cmdline: impl Into<String>) -> Self {
        self.kernel_cmdline = cmdline.into();
        self
    }

    pub fn expected_kernel_hash(mut self, hash: impl Into<String>) -> Self {
        self.expected_kernel_hash = Some(hash.into());
        self
    }

    pub fn expected_initrd_hash(mut self, hash: impl Into<String>) -> Self {
        self.expected_initrd_hash = Some(hash.into());
        self
    }

    pub fn expected_disk_hash(mut self, hash: impl Into<String>) -> Self {
        self.expected_disk_hash = Some(hash.into());
        self
    }

    pub fn checkpoint_path(mut self, path: std::path::PathBuf) -> Self {
        self.checkpoint_path = Some(path);
        self
    }

    pub fn machine_identifier_path(mut self, path: impl AsRef<Path>) -> Self {
        self.machine_identifier_path = Some(path.as_ref().to_path_buf());
        self
    }

    pub fn serial_log_path(mut self, path: impl AsRef<Path>) -> Self {
        self.serial_log_path = Some(path.as_ref().to_path_buf());
        self
    }

    /// Reject kernels built for the wrong CPU architecture.
    /// Reads the first 1024 bytes and checks for architecture-specific magic.
    fn validate_kernel_arch(path: &Path) -> Result<(), ConfigError> {
        use std::io::Read;

        let mut file = std::fs::File::open(path).map_err(ConfigError::Io)?;
        let mut header = [0u8; 1024];
        let n = file.read(&mut header).map_err(ConfigError::Io)?;

        #[cfg(target_arch = "aarch64")]
        {
            // Reject x86_64 bzImage: "HdrS" magic at offset 0x202
            if n > 0x206 {
                let magic = u32::from_le_bytes([header[0x202], header[0x203], header[0x204], header[0x205]]);
                if magic == 0x5372_6448 {
                    return Err(ConfigError::ArchMismatch(format!(
                        "{} is an x86_64 bzImage but this host is aarch64",
                        path.display()
                    )));
                }
            }
        }

        #[cfg(target_arch = "x86_64")]
        {
            // Reject ARM64 Image: magic 0x644d5241 ("ARM\x64") at offset 56
            if n > 60 {
                let magic = u32::from_le_bytes([header[56], header[57], header[58], header[59]]);
                if magic == 0x644d_5241 {
                    return Err(ConfigError::ArchMismatch(format!(
                        "{} is an ARM64 Image but this host is x86_64",
                        path.display()
                    )));
                }
            }
        }

        // Suppress unused-variable warnings on other architectures
        let _ = n;
        Ok(())
    }

    fn hash_cache_name(path: &Path) -> String {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("asset");
        let cache_key_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        // XXH3 selects a filename; the private entry still binds the security digest.
        let digest = capsem_crypto::xxh3::hash(cache_key_path.to_string_lossy().as_bytes());
        format!("{digest:032x}-{name}.capsem-hash-ok")
    }

    fn hash_cache_dir(root: &Path) -> std::io::Result<capsem_foundation::unix::contained::ContainedDir> {
        use capsem_foundation::unix::contained::ContainedDir;

        capsem_foundation::unix::fs::ensure_private_dir_restrict_existing(root)?;
        let run = ContainedDir::open_root(root)?;
        run.validate_private()?;
        let cache = run.descend_or_create(std::ffi::OsStr::new("asset-hash-cache"), 0o700)?;
        cache.validate_private()?;
        Ok(cache)
    }

    fn hash_cache_fingerprint(path: &Path, expected_hash: &str) -> Result<String, ConfigError> {
        let metadata = std::fs::metadata(path)?;
        let modified_ns = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        Ok(format!(
            "v1\nlen={}\nmodified_ns={modified_ns}\nexpected={expected_hash}\n",
            metadata.len()
        ))
    }

    fn verify_hash_cache(path: &Path, expected_hash: &str, root: &Path) -> bool {
        use capsem_foundation::unix::contained::ContainedOpenOptions;

        let Ok(fingerprint) = Self::hash_cache_fingerprint(path, expected_hash) else {
            return false;
        };
        let Ok(cache) = Self::hash_cache_dir(root) else {
            return false;
        };
        let name = Self::hash_cache_name(path);
        let Ok(file) = cache.open_file(std::ffi::OsStr::new(&name), ContainedOpenOptions::read_only()) else {
            return false;
        };
        let mut cached = String::new();
        file.take(512).read_to_string(&mut cached).is_ok() && cached == fingerprint
    }

    fn write_hash_cache(path: &Path, expected_hash: &str, root: &Path) -> std::io::Result<()> {
        let fingerprint = Self::hash_cache_fingerprint(path, expected_hash).map_err(|error| match error {
            ConfigError::Io(error) => error,
            other => std::io::Error::other(other),
        })?;
        let cache = Self::hash_cache_dir(root)?;
        let name = Self::hash_cache_name(path);
        let temporary = format!(".hash-{}.tmp", capsem_crypto::uuid_v4());
        let mut file = cache.create_new_private_file(std::ffi::OsStr::new(&temporary))?;
        let result = (|| {
            file.write_all(fingerprint.as_bytes())?;
            file.sync_all()?;
            cache.rename_to(std::ffi::OsStr::new(&temporary), &cache, std::ffi::OsStr::new(&name))
        })();
        if result.is_err() {
            let _ = cache.remove_non_directory(std::ffi::OsStr::new(&temporary));
        }
        result
    }

    /// The blake3 hex digest an expected-hash value denotes.
    ///
    /// Two spellings reach boot for the same digest: asset manifests carry
    /// bare hex, while release-graph digests and the asset pins derived from
    /// them carry `blake3:<hex>`. Both are accepted here, in the one place
    /// that decides what an expected hash means, so no caller has to remember
    /// which spelling it holds.
    ///
    /// An explicit algorithm tag is honoured rather than string-compared. A
    /// `sha256:` expectation must never be satisfied by a blake3 digest that
    /// happens to match, so any other algorithm is refused instead of being
    /// treated as opaque text that will simply never compare equal.
    fn expected_blake3_hex<'a>(path: &Path, expected: &'a str) -> Result<&'a str, ConfigError> {
        match expected.split_once(':') {
            None => Ok(expected),
            Some(("blake3", hex)) => Ok(hex),
            Some((algorithm, _)) => Err(ConfigError::UnsupportedHashAlgorithm(
                path.display().to_string(),
                algorithm.to_string(),
            )),
        }
    }

    pub fn verify_hash(path: &Path, expected_hash: &str) -> Result<(), ConfigError> {
        Self::verify_hash_in_cache_root(path, expected_hash, &capsem_foundation::paths::capsem_run_dir())
    }

    fn verify_hash_in_cache_root(path: &Path, expected_hash: &str, root: &Path) -> Result<(), ConfigError> {
        let _span = debug_span!("verify_hash", path = %path.display()).entered();
        let expected_hash = Self::expected_blake3_hex(path, expected_hash)?;
        if Self::verify_hash_cache(path, expected_hash, root) {
            return Ok(());
        }

        let mut file = std::fs::File::open(path)?;
        let mut hasher = capsem_crypto::blake3::Hasher::new();
        let mut buffer = vec![0; 65536];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        let hash = hasher.finalize().to_hex().to_string();
        if hash != expected_hash {
            return Err(ConfigError::HashMismatch(
                path.display().to_string(),
                expected_hash.to_string(),
                hash,
            ));
        }
        let _ = Self::write_hash_cache(path, expected_hash, root);
        Ok(())
    }

    pub fn build(mut self) -> Result<VmConfig, ConfigError> {
        if self.cpu_count < MIN_CPU || self.cpu_count > MAX_CPU {
            return Err(ConfigError::CpuOutOfRange(self.cpu_count));
        }
        if self.ram_bytes < MIN_RAM || self.ram_bytes > MAX_RAM {
            return Err(ConfigError::RamOutOfRange(self.ram_bytes));
        }

        let kernel_path = self
            .kernel_path
            .ok_or_else(|| ConfigError::MissingKernel(PathBuf::from("<not set>")))?;
        if !kernel_path.exists() {
            return Err(ConfigError::MissingKernel(kernel_path));
        }
        Self::validate_kernel_arch(&kernel_path)?;
        if let Some(ref expected) = self.expected_kernel_hash {
            Self::verify_hash(&kernel_path, expected)?;
        }

        if let Some(ref initrd) = self.initrd_path {
            if !initrd.exists() {
                return Err(ConfigError::MissingInitrd(initrd.clone()));
            }
            if let Some(ref expected) = self.expected_initrd_hash {
                Self::verify_hash(initrd, expected)?;
            }
        }

        if let Some(ref disk) = self.disk_path {
            if !disk.exists() {
                return Err(ConfigError::MissingDisk(disk.clone()));
            }
            if let Some(ref expected) = self.expected_disk_hash {
                Self::verify_hash(disk, expected)?;
            }
        }

        if let Some(ref scratch) = self.scratch_disk_path {
            if !scratch.exists() {
                return Err(ConfigError::MissingDisk(scratch.clone()));
            }
        }

        // Validate VirtioFS shares
        let mut seen_tags = std::collections::HashSet::new();
        for share in &mut self.virtio_fs_shares {
            if share.tag.is_empty() || share.tag.len() > 36 || !share.tag.is_ascii() {
                return Err(ConfigError::InvalidVirtioFsTag(share.tag.clone()));
            }
            if !seen_tags.insert(&share.tag) {
                return Err(ConfigError::DuplicateVirtioFsTag(share.tag.clone()));
            }
            if !share.host_path.is_dir() {
                return Err(ConfigError::MissingVirtioFsDir(share.host_path.clone()));
            }
            share.host_path = share.host_path.canonicalize()?;
        }

        Ok(VmConfig {
            cpu_count: self.cpu_count,
            ram_bytes: self.ram_bytes,
            // Owner confinement grants canonical resources. Resolve aliases
            // before confinement so the hypervisor opens those same paths.
            // DiskImages2 can throw a C++ exception when stat of an alias is
            // denied, rather than returning the documented NSError.
            kernel_path: kernel_path.canonicalize()?,
            initrd_path: self.initrd_path.map(std::fs::canonicalize).transpose()?,
            disk_path: self.disk_path.map(std::fs::canonicalize).transpose()?,
            scratch_disk_path: self.scratch_disk_path.map(std::fs::canonicalize).transpose()?,
            virtio_fs_shares: self.virtio_fs_shares,
            kernel_cmdline: self.kernel_cmdline,
            expected_kernel_hash: self.expected_kernel_hash,
            expected_initrd_hash: self.expected_initrd_hash,
            checkpoint_path: self.checkpoint_path,
            expected_disk_hash: self.expected_disk_hash,
            machine_identifier_path: self.machine_identifier_path,
            serial_log: self
                .serial_log_path
                .map(|path| {
                    capsem_foundation::telemetry::CappedLogWriter::open(
                        &path,
                        capsem_foundation::telemetry::SERIAL_LOG_MAX_BYTES,
                    )
                    .map(capsem_foundation::telemetry::CappedLogWriter::shared)
                })
                .transpose()?,
        })
    }
}

#[cfg(test)]
mod tests;
