//! Tests for `config` (extracted from inline `mod tests`).

use super::*;
use std::io::Write;

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("capsem-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(b"fake").unwrap();
    path.canonicalize().unwrap()
}

// --- valid configs ---

#[test]
fn serial_log_is_opened_during_config_preparation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("serial.log");
    let config = VmConfig::builder()
        .kernel_path(temp_file("vmlinuz-serial-prepared"))
        .serial_log_path(&path)
        .build()
        .unwrap();
    assert!(
        path.is_file(),
        "serial output must be prepared before owner confinement"
    );
    let mut console = config.serial_log.unwrap();
    let mut terminal = console.clone();
    console.write_all(b"console\n").unwrap();
    terminal.write_all(b"terminal\n").unwrap();
    assert_eq!(
        capsem_foundation::telemetry::read_log_tail_bytes(&path, usize::MAX).unwrap(),
        b"console\nterminal\n"
    );
}

#[test]
fn valid_config_minimal() {
    let kernel = temp_file("vmlinuz-valid-min");
    let config = VmConfig::builder().kernel_path(&kernel).build().unwrap();
    assert_eq!(config.cpu_count, 4); // default
    assert_eq!(config.ram_bytes, 4 * 1024 * 1024 * 1024); // default 4GB
    assert_eq!(config.kernel_cmdline, KERNEL_CMDLINE);
    assert!(config.initrd_path.is_none());
    assert!(config.disk_path.is_none());
}

#[test]
fn valid_config_all_fields() {
    let kernel = temp_file("vmlinuz-full");
    let initrd = temp_file("initrd-full");
    let disk = temp_file("disk-full");
    let config = VmConfig::builder()
        .cpu_count(4)
        .ram_bytes(4 * 1024 * 1024 * 1024)
        .kernel_path(&kernel)
        .initrd_path(&initrd)
        .disk_path(&disk)
        .kernel_cmdline("console=ttyS0 root=/dev/vda rw quiet")
        .build()
        .unwrap();
    assert_eq!(config.cpu_count, 4);
    assert_eq!(config.ram_bytes, 4 * 1024 * 1024 * 1024);
    assert_eq!(config.kernel_path, kernel);
    assert_eq!(config.initrd_path.unwrap(), initrd);
    assert_eq!(config.disk_path.unwrap(), disk);
    assert_eq!(config.kernel_cmdline, "console=ttyS0 root=/dev/vda rw quiet");
}

// --- CPU boundary tests ---

#[test]
fn accepts_cpu_min_boundary() {
    let kernel = temp_file("vmlinuz-cpu1");
    let config = VmConfig::builder().cpu_count(1).kernel_path(&kernel).build();
    assert!(config.is_ok());
    assert_eq!(config.unwrap().cpu_count, 1);
}

#[test]
fn accepts_cpu_max_boundary() {
    let kernel = temp_file("vmlinuz-cpu8");
    let config = VmConfig::builder().cpu_count(8).kernel_path(&kernel).build();
    assert!(config.is_ok());
    assert_eq!(config.unwrap().cpu_count, 8);
}

#[test]
fn rejects_cpu_zero() {
    let kernel = temp_file("vmlinuz-cpu0");
    let err = VmConfig::builder().cpu_count(0).kernel_path(&kernel).build();
    assert!(matches!(err, Err(ConfigError::CpuOutOfRange(0))));
}

#[test]
fn rejects_cpu_just_above_max() {
    let kernel = temp_file("vmlinuz-cpu9");
    let err = VmConfig::builder().cpu_count(9).kernel_path(&kernel).build();
    assert!(matches!(err, Err(ConfigError::CpuOutOfRange(9))));
}

#[test]
fn rejects_cpu_far_above_max() {
    let kernel = temp_file("vmlinuz-cpu99");
    let err = VmConfig::builder().cpu_count(99).kernel_path(&kernel).build();
    assert!(matches!(err, Err(ConfigError::CpuOutOfRange(99))));
}

// --- RAM boundary tests ---

#[test]
fn accepts_ram_min_boundary() {
    let kernel = temp_file("vmlinuz-ram-min");
    let config = VmConfig::builder()
        .ram_bytes(256 * 1024 * 1024) // exactly 256MB
        .kernel_path(&kernel)
        .build();
    assert!(config.is_ok());
}

#[test]
fn accepts_ram_max_boundary() {
    let kernel = temp_file("vmlinuz-ram-max");
    let config = VmConfig::builder()
        .ram_bytes(16 * 1024 * 1024 * 1024) // exactly 16GB
        .kernel_path(&kernel)
        .build();
    assert!(config.is_ok());
}

#[test]
fn rejects_ram_just_below_min() {
    let kernel = temp_file("vmlinuz-ram-below");
    let err = VmConfig::builder()
        .ram_bytes(256 * 1024 * 1024 - 1)
        .kernel_path(&kernel)
        .build();
    assert!(matches!(err, Err(ConfigError::RamOutOfRange(_))));
}

#[test]
fn rejects_ram_just_above_max() {
    let kernel = temp_file("vmlinuz-ram-above");
    let err = VmConfig::builder()
        .ram_bytes(16 * 1024 * 1024 * 1024 + 1)
        .kernel_path(&kernel)
        .build();
    assert!(matches!(err, Err(ConfigError::RamOutOfRange(_))));
}

#[test]
fn rejects_ram_zero() {
    let kernel = temp_file("vmlinuz-ram0");
    let err = VmConfig::builder().ram_bytes(0).kernel_path(&kernel).build();
    assert!(matches!(err, Err(ConfigError::RamOutOfRange(0))));
}

#[test]
fn rejects_ram_very_large() {
    let kernel = temp_file("vmlinuz-ram-huge");
    let err = VmConfig::builder()
        .ram_bytes(32 * 1024 * 1024 * 1024)
        .kernel_path(&kernel)
        .build();
    assert!(matches!(err, Err(ConfigError::RamOutOfRange(_))));
}

// --- kernel path tests ---

#[test]
fn rejects_no_kernel_path_set() {
    let err = VmConfig::builder().build();
    assert!(matches!(err, Err(ConfigError::MissingKernel(_))));
}

#[test]
fn rejects_nonexistent_kernel_file() {
    let err = VmConfig::builder().kernel_path("/nonexistent/vmlinuz").build();
    assert!(matches!(err, Err(ConfigError::MissingKernel(_))));
}

#[test]
fn kernel_error_contains_path() {
    let err = VmConfig::builder()
        .kernel_path("/nonexistent/vmlinuz")
        .build()
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("/nonexistent/vmlinuz"), "error should contain path: {msg}");
}

// --- kernel arch validation tests ---

#[cfg(target_arch = "aarch64")]
#[test]
fn rejects_x86_64_bzimage_on_aarch64() {
    let dir = std::env::temp_dir().join("capsem-test-arch");
    std::fs::create_dir_all(&dir).unwrap();
    let kernel = dir.join("vmlinuz-bzimage");
    let mut data = vec![0u8; 4096];
    // bzImage "HdrS" magic at offset 0x202
    data[0x202..0x206].copy_from_slice(&0x5372_6448u32.to_le_bytes());
    std::fs::write(&kernel, &data).unwrap();
    let err = VmConfig::builder().kernel_path(&kernel).build();
    assert!(matches!(err, Err(ConfigError::ArchMismatch(_))));
    let msg = err.unwrap_err().to_string();
    assert!(msg.contains("x86_64"), "error should mention x86_64: {msg}");
}

#[cfg(target_arch = "x86_64")]
#[test]
fn rejects_arm64_image_on_x86_64() {
    let dir = std::env::temp_dir().join("capsem-test-arch");
    std::fs::create_dir_all(&dir).unwrap();
    let kernel = dir.join("vmlinuz-arm64");
    let mut data = vec![0u8; 4096];
    // ARM64 Image magic at offset 56
    data[56..60].copy_from_slice(&0x644d_5241u32.to_le_bytes());
    std::fs::write(&kernel, &data).unwrap();
    let err = VmConfig::builder().kernel_path(&kernel).build();
    assert!(matches!(err, Err(ConfigError::ArchMismatch(_))));
    let msg = err.unwrap_err().to_string();
    assert!(msg.contains("ARM64"), "error should mention ARM64: {msg}");
}

#[test]
fn accepts_correct_arch_kernel() {
    // A kernel with no recognized wrong-arch magic should pass validation.
    let kernel = temp_file("vmlinuz-correct-arch");
    let config = VmConfig::builder().kernel_path(&kernel).build();
    assert!(config.is_ok());
}

// --- initrd path tests ---

#[test]
fn rejects_nonexistent_initrd() {
    let kernel = temp_file("vmlinuz-initrd-bad");
    let err = VmConfig::builder()
        .kernel_path(&kernel)
        .initrd_path("/nonexistent/initrd.img")
        .build();
    assert!(matches!(err, Err(ConfigError::MissingInitrd(_))));
}

#[test]
fn accepts_valid_initrd() {
    let kernel = temp_file("vmlinuz-initrd-ok");
    let initrd = temp_file("initrd-ok");
    let config = VmConfig::builder().kernel_path(&kernel).initrd_path(&initrd).build();
    assert!(config.is_ok());
    assert_eq!(config.unwrap().initrd_path.unwrap(), initrd);
}

// --- disk path tests ---

#[test]
fn rejects_nonexistent_disk() {
    let kernel = temp_file("vmlinuz-disk-bad");
    let err = VmConfig::builder()
        .kernel_path(&kernel)
        .disk_path("/nonexistent/rootfs.erofs")
        .build();
    assert!(matches!(err, Err(ConfigError::MissingDisk(_))));
}

#[test]
fn accepts_valid_disk() {
    let kernel = temp_file("vmlinuz-disk-ok");
    let disk = temp_file("rootfs-ok.img");
    let config = VmConfig::builder().kernel_path(&kernel).disk_path(&disk).build();
    assert!(config.is_ok());
    assert_eq!(config.unwrap().disk_path.unwrap(), disk);
}

// --- scratch disk path tests ---

#[test]
fn rejects_nonexistent_scratch_disk() {
    let kernel = temp_file("vmlinuz-scratch-bad");
    let err = VmConfig::builder()
        .kernel_path(&kernel)
        .scratch_disk_path("/nonexistent/scratch.img")
        .build();
    assert!(matches!(err, Err(ConfigError::MissingDisk(_))));
}

#[test]
fn accepts_valid_scratch_disk() {
    let kernel = temp_file("vmlinuz-scratch-ok");
    let scratch = temp_file("scratch-ok.img");
    let config = VmConfig::builder()
        .kernel_path(&kernel)
        .scratch_disk_path(&scratch)
        .build();
    assert!(config.is_ok());
    assert_eq!(config.unwrap().scratch_disk_path.unwrap(), scratch);
}

#[test]
fn accepts_both_disk_and_scratch_disk() {
    let kernel = temp_file("vmlinuz-both-disks");
    let disk = temp_file("rootfs-both.img");
    let scratch = temp_file("scratch-both.img");
    let config = VmConfig::builder()
        .kernel_path(&kernel)
        .disk_path(&disk)
        .scratch_disk_path(&scratch)
        .build()
        .unwrap();
    assert_eq!(config.disk_path.unwrap(), disk);
    assert_eq!(config.scratch_disk_path.unwrap(), scratch);
}

// --- builder defaults ---

#[test]
fn builder_defaults_are_sane() {
    let b = VmConfigBuilder::default();
    assert_eq!(b.cpu_count, 4);
    assert_eq!(b.ram_bytes, 4 * 1024 * 1024 * 1024);
    assert!(b.kernel_path.is_none());
    assert!(b.initrd_path.is_none());
    assert!(b.disk_path.is_none());
    assert!(b.scratch_disk_path.is_none());
    assert_eq!(b.kernel_cmdline, KERNEL_CMDLINE);
}

#[test]
fn builder_is_chainable() {
    let kernel = temp_file("vmlinuz-chain");
    // all setters return Self so this should compile and work
    let config = VmConfig::builder()
        .cpu_count(3)
        .ram_bytes(2 * 1024 * 1024 * 1024)
        .kernel_path(&kernel)
        .kernel_cmdline("quiet")
        .build()
        .unwrap();
    assert_eq!(config.cpu_count, 3);
    assert_eq!(config.ram_bytes, 2 * 1024 * 1024 * 1024);
    assert_eq!(config.kernel_cmdline, "quiet");
}

// --- error display ---

#[test]
fn cpu_error_displays_value() {
    let err = ConfigError::CpuOutOfRange(42);
    let msg = err.to_string();
    assert!(msg.contains("42"), "should contain the value: {msg}");
    assert!(msg.contains("1"), "should contain min bound: {msg}");
    assert!(msg.contains("8"), "should contain max bound: {msg}");
}

#[test]
fn ram_error_displays_value() {
    let err = ConfigError::RamOutOfRange(999);
    let msg = err.to_string();
    assert!(msg.contains("999"), "should contain the value: {msg}");
}

// --- validation order: cpu/ram checked before file existence ---

#[test]
fn cpu_validated_before_kernel_check() {
    // Even with no kernel set, cpu out of range should be the error
    let err = VmConfig::builder().cpu_count(0).build().unwrap_err();
    assert!(matches!(err, ConfigError::CpuOutOfRange(0)));
}

#[test]
fn ram_validated_before_kernel_check() {
    let err = VmConfig::builder().ram_bytes(0).build().unwrap_err();
    assert!(matches!(err, ConfigError::RamOutOfRange(0)));
}

// --- VirtioFS share tests ---

#[test]
fn accepts_valid_virtiofs_share() {
    let kernel = temp_file("vmlinuz-vfs-ok");
    let share_dir = std::env::temp_dir().join("capsem-test-vfs-ok");
    std::fs::create_dir_all(&share_dir).unwrap();
    let config = VmConfig::builder()
        .kernel_path(&kernel)
        .virtio_fs_share("capsem", &share_dir, false)
        .build()
        .unwrap();
    assert_eq!(config.virtio_fs_shares.len(), 1);
    assert_eq!(config.virtio_fs_shares[0].tag, "capsem");
    assert!(!config.virtio_fs_shares[0].read_only);
}

#[test]
fn accepts_multiple_virtiofs_shares() {
    let kernel = temp_file("vmlinuz-vfs-multi");
    let dir1 = std::env::temp_dir().join("capsem-test-vfs-m1");
    let dir2 = std::env::temp_dir().join("capsem-test-vfs-m2");
    std::fs::create_dir_all(&dir1).unwrap();
    std::fs::create_dir_all(&dir2).unwrap();
    let config = VmConfig::builder()
        .kernel_path(&kernel)
        .virtio_fs_share("overlay", &dir1, false)
        .virtio_fs_share("cache", &dir2, true)
        .build()
        .unwrap();
    assert_eq!(config.virtio_fs_shares.len(), 2);
}

#[test]
fn rejects_virtiofs_missing_dir() {
    let kernel = temp_file("vmlinuz-vfs-nodir");
    let err = VmConfig::builder()
        .kernel_path(&kernel)
        .virtio_fs_share("capsem", "/nonexistent/virtiofs/dir", false)
        .build();
    assert!(matches!(err, Err(ConfigError::MissingVirtioFsDir(_))));
}

#[test]
fn rejects_virtiofs_empty_tag() {
    let kernel = temp_file("vmlinuz-vfs-empty-tag");
    let dir = std::env::temp_dir().join("capsem-test-vfs-et");
    std::fs::create_dir_all(&dir).unwrap();
    let err = VmConfig::builder()
        .kernel_path(&kernel)
        .virtio_fs_share("", &dir, false)
        .build();
    assert!(matches!(err, Err(ConfigError::InvalidVirtioFsTag(_))));
}

#[test]
fn rejects_virtiofs_tag_too_long() {
    let kernel = temp_file("vmlinuz-vfs-long-tag");
    let dir = std::env::temp_dir().join("capsem-test-vfs-lt");
    std::fs::create_dir_all(&dir).unwrap();
    let long_tag = "a".repeat(37);
    let err = VmConfig::builder()
        .kernel_path(&kernel)
        .virtio_fs_share(long_tag, &dir, false)
        .build();
    assert!(matches!(err, Err(ConfigError::InvalidVirtioFsTag(_))));
}

#[test]
fn accepts_virtiofs_tag_at_max_length() {
    let kernel = temp_file("vmlinuz-vfs-max-tag");
    let dir = std::env::temp_dir().join("capsem-test-vfs-mt");
    std::fs::create_dir_all(&dir).unwrap();
    let max_tag = "a".repeat(36);
    let config = VmConfig::builder()
        .kernel_path(&kernel)
        .virtio_fs_share(max_tag, &dir, false)
        .build()
        .unwrap();
    assert_eq!(config.virtio_fs_shares[0].tag.len(), 36);
}

#[test]
fn rejects_virtiofs_duplicate_tags() {
    let kernel = temp_file("vmlinuz-vfs-dup");
    let dir1 = std::env::temp_dir().join("capsem-test-vfs-d1");
    let dir2 = std::env::temp_dir().join("capsem-test-vfs-d2");
    std::fs::create_dir_all(&dir1).unwrap();
    std::fs::create_dir_all(&dir2).unwrap();
    let err = VmConfig::builder()
        .kernel_path(&kernel)
        .virtio_fs_share("capsem", &dir1, false)
        .virtio_fs_share("capsem", &dir2, true)
        .build();
    assert!(matches!(err, Err(ConfigError::DuplicateVirtioFsTag(_))));
}

#[test]
fn rejects_virtiofs_non_ascii_tag() {
    let kernel = temp_file("vmlinuz-vfs-unicode");
    let dir = std::env::temp_dir().join("capsem-test-vfs-uni");
    std::fs::create_dir_all(&dir).unwrap();
    let err = VmConfig::builder()
        .kernel_path(&kernel)
        .virtio_fs_share("caps\u{00e9}m", &dir, false)
        .build();
    assert!(matches!(err, Err(ConfigError::InvalidVirtioFsTag(_))));
}

#[test]
fn no_virtiofs_shares_by_default() {
    let b = VmConfigBuilder::default();
    assert!(b.virtio_fs_shares.is_empty());
}

// --- hash verification tests ---

#[test]
fn hash_verification_succeeds_with_correct_blake3() {
    let dir = tempfile::tempdir().unwrap();
    let kernel = dir.path().join("vmlinuz");
    let initrd = dir.path().join("initrd.img");
    let rootfs = dir.path().join("rootfs.erofs");
    std::fs::write(&kernel, b"test kernel data").unwrap();
    std::fs::write(&initrd, b"test initrd data").unwrap();
    std::fs::write(&rootfs, b"test rootfs data").unwrap();

    let kh = capsem_crypto::blake3::hash(b"test kernel data").to_hex().to_string();
    let ih = capsem_crypto::blake3::hash(b"test initrd data").to_hex().to_string();
    let rh = capsem_crypto::blake3::hash(b"test rootfs data").to_hex().to_string();

    let config = VmConfig::builder()
        .kernel_path(&kernel)
        .expected_kernel_hash(&kh)
        .initrd_path(&initrd)
        .expected_initrd_hash(&ih)
        .disk_path(&rootfs)
        .expected_disk_hash(&rh)
        .build();
    assert!(config.is_ok(), "all hashes match, build should succeed");
}

#[test]
fn algorithm_tagged_pins_verify_against_the_same_digest_as_bare_hex() {
    // Asset pins derived from the release graph spell the digest
    // `blake3:<hex>`; asset manifests spell the same digest as bare hex. Boot
    // receives whichever the caller holds, so both must verify the same bytes
    // rather than one of them failing as a mismatch against itself.
    let dir = tempfile::tempdir().unwrap();
    let kernel = dir.path().join("vmlinuz");
    std::fs::write(&kernel, b"test kernel data").unwrap();
    let hex = capsem_crypto::blake3::hash(b"test kernel data").to_hex().to_string();

    VmConfig::verify_hash(&kernel, &hex).unwrap();
    VmConfig::verify_hash(&kernel, &format!("blake3:{hex}")).unwrap();
}

#[test]
fn a_tagged_pin_still_rejects_the_wrong_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let kernel = dir.path().join("vmlinuz");
    std::fs::write(&kernel, b"test kernel data").unwrap();
    let wrong = capsem_crypto::blake3::hash(b"other kernel data").to_hex().to_string();

    let result = VmConfig::verify_hash(&kernel, &format!("blake3:{wrong}"));
    assert!(
        matches!(result, Err(ConfigError::HashMismatch(..))),
        "accepting the tag must not stop verifying the digest: {result:?}"
    );
}

#[test]
fn a_non_blake3_algorithm_is_refused_rather_than_never_matching() {
    // A `sha256:` pin must not be quietly compared against a blake3 digest.
    // Silently never matching would read as asset corruption; the real fault
    // is that boot cannot verify that algorithm at all.
    let dir = tempfile::tempdir().unwrap();
    let kernel = dir.path().join("vmlinuz");
    std::fs::write(&kernel, b"test kernel data").unwrap();
    let sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    let result = VmConfig::verify_hash(&kernel, &format!("sha256:{sha}"));
    assert!(
        matches!(result, Err(ConfigError::UnsupportedHashAlgorithm(..))),
        "unverifiable algorithm must name itself, not pose as a mismatch: {result:?}"
    );
}

#[test]
fn hash_verification_cache_is_metadata_and_hash_bound() {
    let dir = tempfile::tempdir().unwrap();
    let kernel = dir.path().join("vmlinuz");
    let run = dir.path().join("run");
    std::fs::write(&kernel, b"test kernel data").unwrap();
    let hash = capsem_crypto::blake3::hash(b"test kernel data").to_hex().to_string();

    VmConfig::verify_hash_in_cache_root(&kernel, &hash, &run).unwrap();
    let cache = VmConfig::hash_cache_path_in(&kernel, &run);
    assert!(cache.exists());
    assert_ne!(cache.parent(), kernel.parent());
    VmConfig::verify_hash_in_cache_root(&kernel, &hash, &run).unwrap();

    std::fs::write(&kernel, b"corrupted kernel data").unwrap();
    let result = VmConfig::verify_hash_in_cache_root(&kernel, &hash, &run);
    assert!(
        matches!(result, Err(ConfigError::HashMismatch(..))),
        "stale cache must not hide asset corruption: {result:?}"
    );
}

#[test]
fn hash_cache_rejects_a_forged_symlink_and_never_writes_its_target() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let dir = tempfile::tempdir().unwrap();
    let kernel = dir.path().join("vmlinuz");
    let run = dir.path().join("run");
    let target = dir.path().join("outside");
    std::fs::write(&kernel, b"corrupted kernel data").unwrap();
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    let expected = capsem_crypto::blake3::hash(b"correct kernel data").to_hex().to_string();
    let forged = VmConfigBuilder::hash_cache_fingerprint(&kernel, &expected).unwrap();
    std::fs::write(&target, &forged).unwrap();

    let cache = VmConfig::hash_cache_path_in(&kernel, &run);
    std::fs::create_dir(cache.parent().unwrap()).unwrap();
    std::fs::set_permissions(cache.parent().unwrap(), std::fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&target, &cache).unwrap();

    assert!(matches!(
        VmConfig::verify_hash_in_cache_root(&kernel, &expected, &run),
        Err(ConfigError::HashMismatch(..))
    ));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), forged);
    assert_eq!(std::fs::metadata(&run).unwrap().permissions().mode() & 0o777, 0o700);
}

#[test]
fn hash_verification_fails_on_corrupted_kernel() {
    let dir = tempfile::tempdir().unwrap();
    let kernel = dir.path().join("vmlinuz");
    std::fs::write(&kernel, b"corrupted kernel").unwrap();
    let wrong_hash = capsem_crypto::blake3::hash(b"correct kernel").to_hex().to_string();

    let result = VmConfig::builder()
        .kernel_path(&kernel)
        .expected_kernel_hash(&wrong_hash)
        .build();
    assert!(
        matches!(result, Err(ConfigError::HashMismatch(..))),
        "wrong hash should produce HashMismatch, got: {result:?}"
    );
}

#[test]
fn no_expected_hash_skips_verification() {
    let dir = tempfile::tempdir().unwrap();
    let kernel = dir.path().join("vmlinuz");
    std::fs::write(&kernel, b"any content at all").unwrap();

    let config = VmConfig::builder().kernel_path(&kernel).build();
    assert!(config.is_ok(), "no hash set means no verification");
}

#[test]
fn kernel_cmdline_carries_every_hardening_flag() {
    let flags: Vec<&str> = KERNEL_CMDLINE.split_whitespace().collect();
    for flag in [
        "root=/dev/vda",
        "ro",
        "slab_nomerge",
        "page_alloc.shuffle=1",
        "oops=panic",
        "audit=1",
        "audit_backlog_limit=8192",
    ] {
        assert!(flags.contains(&flag), "{flag} missing from {KERNEL_CMDLINE}");
    }
    #[cfg(target_arch = "x86_64")]
    for flag in ["console=ttyS0", "panic=-1", "reboot=t"] {
        assert!(flags.contains(&flag), "{flag} missing from {KERNEL_CMDLINE}");
    }
    #[cfg(not(target_arch = "x86_64"))]
    assert!(flags.contains(&"console=hvc0"));
}

#[test]
fn kernel_cmdline_disables_guest_heap_wiping_even_with_kernel_defaults_on() {
    let flags: Vec<&str> = KERNEL_CMDLINE.split_whitespace().collect();
    for name in ["init_on_alloc", "init_on_free"] {
        let prefix = format!("{name}=");
        let settings: Vec<_> = flags.iter().copied().filter(|flag| flag.starts_with(&prefix)).collect();
        let expected = format!("{name}=0");
        assert_eq!(settings, [expected.as_str()], "{KERNEL_CMDLINE}");
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn x86_default_boot_keeps_dma_bouncing_with_a_small_initial_pool() {
    let config = VmConfigBuilder::default();
    let pools: Vec<_> = config
        .kernel_cmdline
        .split_whitespace()
        .filter(|flag| flag.starts_with("swiotlb="))
        .collect();
    assert_eq!(pools, ["swiotlb=2048"], "bouncing must not be disabled or overridden");
}

#[test]
fn resolves_asset_and_share_aliases_before_host_confinement() {
    let root = tempfile::tempdir().unwrap();
    let actual = root.path().join("actual");
    std::fs::create_dir(&actual).unwrap();
    for file in ["kernel", "initrd", "disk", "scratch"] {
        std::fs::write(actual.join(file), b"fake").unwrap();
    }
    let alias = root.path().join("alias");
    std::os::unix::fs::symlink(&actual, &alias).unwrap();
    let config = VmConfig::builder()
        .kernel_path(alias.join("kernel"))
        .initrd_path(alias.join("initrd"))
        .disk_path(alias.join("disk"))
        .scratch_disk_path(alias.join("scratch"))
        .virtio_fs_share("workspace", &alias, false)
        .build()
        .unwrap();
    assert_eq!(config.kernel_path, actual.join("kernel").canonicalize().unwrap());
    assert_eq!(
        config.initrd_path.unwrap(),
        actual.join("initrd").canonicalize().unwrap()
    );
    assert_eq!(config.disk_path.unwrap(), actual.join("disk").canonicalize().unwrap());
    assert_eq!(
        config.scratch_disk_path.unwrap(),
        actual.join("scratch").canonicalize().unwrap()
    );
    assert_eq!(config.virtio_fs_shares[0].host_path, actual.canonicalize().unwrap());
}
