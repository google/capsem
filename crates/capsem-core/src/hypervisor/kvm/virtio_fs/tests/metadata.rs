use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use capsem_foundation::unix::contained::{ContainedDir, FileTimeSpec};
use capsem_proto::upstream_grant::GuestFileTime;

use super::tests::{build_request, lookup, make_header, response_error, temp_share, test_processor};
use super::*;

struct LocalMetadataAuthority(PathBuf);

impl crate::GuestMetadataAuthority for LocalMetadataAuthority {
    fn set_mode(&self, relative_path: &[u8], mode: u16) -> std::io::Result<()> {
        let root = ContainedDir::open_root(&self.0)?;
        root.set_relative_mode(Path::new(std::ffi::OsStr::from_bytes(relative_path)), u32::from(mode))
    }

    fn set_times(&self, relative_path: &[u8], atime: GuestFileTime, mtime: GuestFileTime) -> std::io::Result<()> {
        let convert = |value| match value {
            GuestFileTime::Omit => FileTimeSpec::Omit,
            GuestFileTime::Now => FileTimeSpec::Now,
            GuestFileTime::Exact { seconds, nanoseconds } => FileTimeSpec::Exact { seconds, nanoseconds },
        };
        let root = ContainedDir::open_root(&self.0)?;
        root.set_relative_times(
            Path::new(std::ffi::OsStr::from_bytes(relative_path)),
            convert(atime),
            convert(mtime),
        )
    }
}

pub(super) fn metadata_authority(dir: &Path) -> Arc<dyn crate::GuestMetadataAuthority> {
    Arc::new(LocalMetadataAuthority(dir.to_path_buf()))
}

#[test]
fn setattr_timestamps_use_the_metadata_authority() {
    let dir = temp_share("setattr-times");
    let path = dir.join("f.txt");
    std::fs::write(&path, b"x").unwrap();
    let mut proc = test_processor(&dir);
    let ino = lookup(&mut proc, 1, "f.txt").unwrap();
    let attr_in = FuseSetAttrIn {
        valid: FATTR_ATIME | FATTR_MTIME,
        padding: 0,
        fh: 0,
        size: 0,
        lock_owner: 0,
        atime: 1_234_567,
        mtime: 2_345_678,
        ctime: 0,
        atimensec: 123_456_789,
        mtimensec: 987_654_321,
        ctimensec: 0,
        mode: 0,
        unused4: 0,
        uid: 0,
        gid: 0,
        unused5: 0,
    };

    let h = make_header(FUSE_SETATTR, ino, 4);
    let resp = proc.handle_request(&build_request(&h, fuse::as_bytes(&attr_in)));

    assert_eq!(response_error(&resp), 0);
    let metadata = std::fs::metadata(path).unwrap();
    assert_eq!((metadata.atime(), metadata.atime_nsec()), (1_234_567, 123_456_789));
    assert_eq!((metadata.mtime(), metadata.mtime_nsec()), (2_345_678, 987_654_321));
}

#[test]
fn setattr_timestamps_never_fall_back_to_owner_authority() {
    let dir = temp_share("setattr-times-no-broker");
    let path = dir.join("f.txt");
    std::fs::write(&path, b"x").unwrap();
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    let mut proc = test_processor(&dir);
    proc.metadata_authority = None;
    let ino = lookup(&mut proc, 1, "f.txt").unwrap();
    let attr_in = FuseSetAttrIn {
        valid: FATTR_MTIME_NOW,
        padding: 0,
        fh: 0,
        size: 0,
        lock_owner: 0,
        atime: 0,
        mtime: 0,
        ctime: 0,
        atimensec: 0,
        mtimensec: 0,
        ctimensec: 0,
        mode: 0,
        unused4: 0,
        uid: 0,
        gid: 0,
        unused5: 0,
    };

    let h = make_header(FUSE_SETATTR, ino, 5);
    let resp = proc.handle_request(&build_request(&h, fuse::as_bytes(&attr_in)));

    assert_eq!(response_error(&resp), -libc::EPERM);
    assert_eq!(std::fs::metadata(path).unwrap().modified().unwrap(), before);
}

fn query_statfs(proc: &mut FuseProcessor, unique: u64) -> (Vec<u8>, FuseKStatfs) {
    let header = make_header(FUSE_STATFS, 1, unique);
    let resp = proc.handle_request(&build_request(&header, &[]));
    assert_eq!(response_error(&resp), 0);
    let kstatfs: FuseKStatfs = fuse::read_struct(&resp[std::mem::size_of::<FuseOutHeader>()..]).unwrap();
    (resp, kstatfs)
}

fn assert_statfs_invariants(kstatfs: &FuseKStatfs) {
    assert!(kstatfs.blocks > 0);
    assert!(kstatfs.files > 0);
    assert!(kstatfs.bavail <= kstatfs.bfree);
    assert!(kstatfs.bfree <= kstatfs.blocks);
    assert!(kstatfs.ffree <= kstatfs.files);
    assert_eq!(kstatfs.bsize, ops_meta::VIRTUAL_STATFS_BLOCK_SIZE);
    assert_eq!(kstatfs.frsize, ops_meta::VIRTUAL_STATFS_BLOCK_SIZE);
    assert_eq!(kstatfs.namelen, ops_meta::VIRTUAL_STATFS_NAME_MAX);
    assert_eq!(kstatfs.padding, 0);
    assert_eq!(kstatfs.spare, [0; 6]);
}

#[test]
fn statfs_reports_virtual_capacity_and_invariants() {
    let dir = temp_share("statfs-virtual-invariants");
    let mut proc = test_processor(&dir);

    let (_, kstatfs) = query_statfs(&mut proc, 10);
    assert_statfs_invariants(&kstatfs);
    assert_eq!(kstatfs.blocks, ops_meta::VIRTUAL_STATFS_BLOCKS);
    assert_eq!(kstatfs.bfree, ops_meta::VIRTUAL_STATFS_BLOCKS);
    assert_eq!(kstatfs.bavail, ops_meta::VIRTUAL_STATFS_BLOCKS);
    assert_eq!(kstatfs.files, ops_meta::VIRTUAL_STATFS_FILES);
    assert_eq!(kstatfs.ffree, ops_meta::VIRTUAL_STATFS_FILES);
}

#[test]
fn statfs_read_only_share_reports_zero_free_capacity() {
    let dir = temp_share("statfs-read-only");
    let mut device = VirtioFsDevice::new("capsem-image", &dir, true, None, -1, Arc::new(AtomicU32::new(0))).unwrap();
    let mut proc = device.processor.take().unwrap();

    let (_, kstatfs) = query_statfs(&mut proc, 20);
    assert_statfs_invariants(&kstatfs);
    assert_eq!(kstatfs.blocks, ops_meta::VIRTUAL_STATFS_BLOCKS);
    assert_eq!(kstatfs.files, ops_meta::VIRTUAL_STATFS_FILES);
    assert_eq!(kstatfs.bfree, 0);
    assert_eq!(kstatfs.bavail, 0);
    assert_eq!(kstatfs.ffree, 0);
}

#[test]
fn statfs_is_invariant_under_sibling_share_allocations() {
    use std::io::Write as _;

    let share_a = temp_share("statfs-iso-a");
    let share_b = temp_share("statfs-iso-b");
    let ro_dir = temp_share("statfs-iso-ro");

    let mut proc_a = test_processor(&share_a);
    let mut ro_device =
        VirtioFsDevice::new("capsem-image", &ro_dir, true, None, -1, Arc::new(AtomicU32::new(0))).unwrap();
    let mut proc_ro = ro_device.processor.take().unwrap();

    let (rw_before_bytes, rw_before) = query_statfs(&mut proc_a, 30);
    let (ro_before_bytes, ro_before) = query_statfs(&mut proc_ro, 30);

    // Allocate real blocks and inodes in a sibling VM share on the same host filesystem.
    let mut payload = std::fs::File::create(share_b.join("churn.bin")).unwrap();
    payload.write_all(&vec![0xA5u8; 8 * 1024 * 1024]).unwrap();
    payload.sync_all().unwrap();
    for idx in 0..64 {
        std::fs::write(share_b.join(format!("inode-{idx}")), b"x").unwrap();
    }

    let (rw_after_bytes, rw_after) = query_statfs(&mut proc_a, 30);
    let (ro_after_bytes, ro_after) = query_statfs(&mut proc_ro, 30);

    let _ = std::fs::remove_dir_all(&share_b);

    assert_eq!(
        rw_before_bytes, rw_after_bytes,
        "writable VirtioFS statfs leaked sibling host allocation: before={rw_before:?}, after={rw_after:?}"
    );
    assert_eq!(
        ro_before_bytes, ro_after_bytes,
        "read-only VirtioFS statfs leaked sibling host allocation: before={ro_before:?}, after={ro_after:?}"
    );
}
