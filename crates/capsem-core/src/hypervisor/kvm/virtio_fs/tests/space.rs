//! Guest writes stop before the host volume is full.

use super::tests::{build_request, lookup, make_header, open_file, response_error, temp_share, test_processor};
use super::*;
use capsem_foundation::unix::fs::FilesystemSpace;

const GIB: u64 = 1 << 30;

/// A share on a 1 TiB volume with `available` bytes left. The default
/// reserve is 5 GiB, so guest writes fail below 2.5 GiB.
fn processor_with(dir: &Path, available: u64) -> FuseProcessor {
    let mut proc = test_processor(dir);
    let reserve = DiskReserve::from_settings(&Default::default());
    proc.space = SpaceGate::new(dir.to_path_buf(), Some(reserve));
    set_available(&mut proc, available);
    proc
}

fn set_available(proc: &mut FuseProcessor, available: u64) {
    proc.space.measured = Some(FilesystemSpace {
        total_bytes: 1024 * GIB,
        free_bytes: available,
        available_bytes: available,
    });
}

fn write(proc: &mut FuseProcessor, ino: u64, fh: u64, data: &[u8]) -> i32 {
    let request = FuseWriteIn {
        fh,
        offset: 0,
        size: data.len() as u32,
        write_flags: 0,
        lock_owner: 0,
        flags: 0,
        padding: 0,
    };
    let mut body = fuse::as_bytes(&request).to_vec();
    body.extend_from_slice(data);
    response_error(&proc.handle_request(&build_request(&make_header(FUSE_WRITE, ino, 1), &body)))
}

fn mkdir(proc: &mut FuseProcessor, name: &str) -> i32 {
    let request = FuseMkdirIn { mode: 0o755, umask: 0 };
    let mut body = fuse::as_bytes(&request).to_vec();
    body.extend_from_slice(name.as_bytes());
    body.push(0);
    response_error(&proc.handle_request(&build_request(&make_header(FUSE_MKDIR, 1, 1), &body)))
}

#[test]
fn a_nearly_full_host_refuses_growth_but_still_serves_and_frees_files() {
    let dir = temp_share("space-full");
    std::fs::write(dir.join("kept"), b"before").unwrap();
    let mut proc = processor_with(&dir, 2 * GIB);
    let ino = lookup(&mut proc, 1, "kept").unwrap();
    let fh = open_file(&mut proc, ino, libc::O_RDWR as u32).unwrap();
    assert_eq!(write(&mut proc, ino, fh, b"after!"), -libc::ENOSPC);
    assert_eq!(mkdir(&mut proc, "new"), -libc::ENOSPC);
    assert_eq!(std::fs::read(dir.join("kept")).unwrap(), b"before");
    assert!(!dir.join("new").exists());
    let unlink = build_request(&make_header(FUSE_UNLINK, 1, 1), b"kept\0");
    assert_eq!(
        response_error(&proc.handle_request(&unlink)),
        0,
        "a full disk can be cleaned"
    );
}

#[test]
fn a_write_flood_is_noticed_before_the_recheck_interval() {
    let dir = temp_share("space-flood");
    std::fs::write(dir.join("flood"), b"").unwrap();
    let mut proc = processor_with(&dir, 100 * GIB);
    let ino = lookup(&mut proc, 1, "flood").unwrap();
    let fh = open_file(&mut proc, ino, libc::O_RDWR as u32).unwrap();
    let block = vec![1u8; 1 << 20];
    assert_eq!(write(&mut proc, ino, fh, &block), 0);
    set_available(&mut proc, GIB);
    let refused = (0..64).find(|_| write(&mut proc, ino, fh, &block) == -libc::ENOSPC);
    assert!(refused.is_some(), "64 MiB were accepted on a full host");
}

#[test]
fn a_share_without_a_reserve_is_never_refused() {
    let dir = temp_share("space-none");
    let mut proc = test_processor(&dir);
    set_available(&mut proc, 0);
    assert_eq!(mkdir(&mut proc, "new"), 0);
}

#[test]
fn statfs_reports_no_space_where_writes_start_to_fail() {
    let dir = temp_share("space-statfs");
    let bavail = |proc: &mut FuseProcessor| {
        let response = proc.handle_request(&build_request(&make_header(FUSE_STATFS, 1, 1), &[]));
        let stat: FuseKStatfs = fuse::read_struct(&response[std::mem::size_of::<FuseOutHeader>()..]).unwrap();
        stat.bavail * u64::from(stat.frsize)
    };
    let host = capsem_foundation::unix::fs::filesystem_space(&dir).unwrap();
    let floor = DiskReserve::from_settings(&Default::default()).write_floor(host.total_bytes);
    let seen = bavail(&mut processor_with(&dir, 100 * GIB));
    let expected = host.available_bytes.saturating_sub(floor);
    assert!(
        seen.abs_diff(expected) < GIB,
        "guest sees {seen}, expected about {expected}"
    );
    assert!(host.available_bytes < GIB || seen < host.available_bytes);
}

#[test]
fn a_file_deleted_while_open_stays_measurable_as_it_grows() {
    let dir = temp_share("space-unlinked");
    std::fs::write(dir.join("hidden"), b"").unwrap();
    let mut proc = processor_with(&dir, 100 * GIB);
    let ino = lookup(&mut proc, 1, "hidden").unwrap();
    let fh = open_file(&mut proc, ino, libc::O_RDWR as u32).unwrap();
    let unlink = build_request(&make_header(FUSE_UNLINK, 1, 1), b"hidden\0");
    assert_eq!(response_error(&proc.handle_request(&unlink)), 0);
    let measure = || capsem_foundation::unix::fd::unlinked_file_bytes(&dir).unwrap();
    assert_eq!(write(&mut proc, ino, fh, &vec![7u8; 1 << 20]), 0);
    proc.file_handles.get_file(fh).unwrap().sync_all().unwrap();
    assert!(measure() >= 1 << 20, "{}", measure());
}
