//! A file the guest deleted while it holds it open keeps working through that
//! descriptor: fstat, reads past the cached size, and ftruncate all ask for
//! the attributes of an inode that no longer has a name.

use super::tests::{build_request, lookup, make_header, open_file, response_error, temp_share, test_processor};
use super::*;

fn send(proc: &mut FuseProcessor, opcode: u32, nodeid: u64, body: &[u8]) -> Vec<u8> {
    proc.handle_request(&build_request(&make_header(opcode, nodeid, 1), body))
}

fn attributes(response: &[u8]) -> FuseAttr {
    assert_eq!(response_error(response), 0);
    fuse::read_struct::<FuseAttrOut>(&response[std::mem::size_of::<FuseOutHeader>()..])
        .unwrap()
        .attr
}

fn set_attributes(valid: u32, fh: u64, size: u64) -> Vec<u8> {
    fuse::as_bytes(&FuseSetAttrIn {
        valid,
        padding: 0,
        fh,
        size,
        lock_owner: 0,
        atime: 0,
        mtime: 0,
        ctime: 0,
        atimensec: 0,
        mtimensec: 0,
        ctimensec: 0,
        mode: 0o600,
        unused4: 0,
        uid: 0,
        gid: 0,
        unused5: 0,
    })
    .to_vec()
}

/// A share with `held` open and then deleted by the guest.
fn deleted_while_open(name: &str, flags: i32) -> (PathBuf, FuseProcessor, u64, u64) {
    let dir = temp_share(name);
    std::fs::write(dir.join("held"), b"contents").unwrap();
    let mut proc = test_processor(&dir);
    let ino = lookup(&mut proc, 1, "held").unwrap();
    let fh = open_file(&mut proc, ino, flags as u32).unwrap();
    assert_eq!(response_error(&send(&mut proc, FUSE_UNLINK, 1, b"held\0")), 0);
    (dir, proc, ino, fh)
}

#[test]
fn a_deleted_file_reports_its_attributes_until_its_last_close() {
    let (_dir, mut proc, ino, fh) = deleted_while_open("open-deleted-getattr", libc::O_RDONLY);

    let attr = attributes(&send(&mut proc, FUSE_GETATTR, ino, &[]));
    assert_eq!((attr.ino, attr.size, attr.nlink), (ino, 8, 0));

    let release = FuseReleaseIn {
        fh,
        flags: 0,
        release_flags: 0,
        lock_owner: 0,
    };
    send(&mut proc, FUSE_RELEASE, ino, fuse::as_bytes(&release));
    assert_eq!(response_error(&send(&mut proc, FUSE_GETATTR, ino, &[])), -libc::ENOENT);
}

#[test]
fn a_new_file_at_the_same_name_is_not_mistaken_for_the_deleted_one() {
    let (dir, mut proc, old, _fh) = deleted_while_open("open-deleted-recreated", libc::O_RDONLY);
    std::fs::write(dir.join("held"), b"a different file").unwrap();
    let new = lookup(&mut proc, 1, "held").unwrap();

    assert_eq!(attributes(&send(&mut proc, FUSE_GETATTR, old, &[])).size, 8);
    assert_eq!(attributes(&send(&mut proc, FUSE_GETATTR, new, &[])).size, 16);
}

#[test]
fn a_file_replaced_by_a_rename_stays_readable_through_its_descriptor() {
    let dir = temp_share("open-deleted-replaced");
    std::fs::write(dir.join("held"), b"contents").unwrap();
    std::fs::write(dir.join("next"), b"a replacement").unwrap();
    let mut proc = test_processor(&dir);
    let old = lookup(&mut proc, 1, "held").unwrap();
    open_file(&mut proc, old, libc::O_RDONLY as u32).unwrap();
    let mut body = fuse::as_bytes(&FuseRenameIn { newdir: 1 }).to_vec();
    body.extend_from_slice(b"next\0held\0");
    assert_eq!(response_error(&send(&mut proc, FUSE_RENAME, 1, &body)), 0);

    assert_eq!(attributes(&send(&mut proc, FUSE_GETATTR, old, &[])).size, 8);
}

#[test]
fn a_file_the_host_deleted_reports_its_attributes_too() {
    let dir = temp_share("open-deleted-by-host");
    std::fs::write(dir.join("held"), b"contents").unwrap();
    let mut proc = test_processor(&dir);
    let ino = lookup(&mut proc, 1, "held").unwrap();
    open_file(&mut proc, ino, libc::O_RDONLY as u32).unwrap();
    std::fs::remove_file(dir.join("held")).unwrap();

    assert_eq!(attributes(&send(&mut proc, FUSE_GETATTR, ino, &[])).size, 8);
}

#[test]
fn a_deleted_file_can_be_truncated_through_a_writable_descriptor() {
    let (_dir, mut proc, ino, fh) = deleted_while_open("open-deleted-truncate", libc::O_RDWR);

    // ftruncate(2) sends the size with "now" as the modification time.
    let body = set_attributes(FATTR_SIZE | FATTR_MTIME | FATTR_MTIME_NOW | FATTR_FH, fh, 3);
    assert_eq!(attributes(&send(&mut proc, FUSE_SETATTR, ino, &body)).size, 3);
}

#[test]
fn a_deleted_file_is_not_truncated_through_a_descriptor_that_cannot_write_it() {
    let (dir, mut proc, ino, read_only) = deleted_while_open("open-deleted-read-only", libc::O_RDONLY);
    std::fs::write(dir.join("other"), b"unrelated").unwrap();
    let other = lookup(&mut proc, 1, "other").unwrap();
    let other_fh = open_file(&mut proc, other, libc::O_RDWR as u32).unwrap();

    for fh in [read_only, other_fh, 9999] {
        let body = set_attributes(FATTR_SIZE | FATTR_FH, fh, 0);
        assert!(response_error(&send(&mut proc, FUSE_SETATTR, ino, &body)) < 0, "{fh}");
    }
    assert_eq!(attributes(&send(&mut proc, FUSE_GETATTR, ino, &[])).size, 8);
    assert_eq!(std::fs::read(dir.join("other")).unwrap(), b"unrelated");
}

#[test]
fn a_change_a_deleted_file_cannot_take_is_refused_whole() {
    let (_dir, mut proc, ino, fh) = deleted_while_open("open-deleted-mode", libc::O_RDWR);

    // Modes and exact times go through the metadata authority by path, and
    // this file has none left. Nothing else in the request may be applied.
    for extra in [FATTR_MODE, FATTR_ATIME, FATTR_MTIME] {
        let body = set_attributes(FATTR_SIZE | FATTR_FH | extra, fh, 0);
        assert_eq!(
            response_error(&send(&mut proc, FUSE_SETATTR, ino, &body)),
            -libc::ENOENT
        );
    }
    assert_eq!(attributes(&send(&mut proc, FUSE_GETATTR, ino, &[])).size, 8);
}
