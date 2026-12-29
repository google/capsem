//! Host memory a guest can pin through directory handles and inodes.

use super::tests::{build_request, make_header, response_error, temp_share, test_processor};
use super::*;

const OUT_HDR_SIZE: usize = std::mem::size_of::<FuseOutHeader>();

fn open_root(proc: &mut FuseProcessor) -> Result<u64, i32> {
    let response = proc.handle_request(&build_request(&make_header(FUSE_OPENDIR, 1, 1), &[]));
    match response_error(&response) {
        0 => Ok(fuse::read_struct::<FuseOpenOut>(&response[OUT_HDR_SIZE..]).unwrap().fh),
        errno => Err(-errno),
    }
}

fn close(proc: &mut FuseProcessor, fh: u64) {
    let release = FuseReleaseIn {
        fh,
        flags: 0,
        release_flags: 0,
        lock_owner: 0,
    };
    proc.handle_request(&build_request(
        &make_header(FUSE_RELEASEDIR, 1, 2),
        fuse::as_bytes(&release),
    ));
}

/// Names READDIR returns when the guest pages through with a small buffer.
fn list(proc: &mut FuseProcessor, fh: u64) -> Vec<Vec<u8>> {
    let header_len = std::mem::size_of::<FuseDirent>();
    let mut names = Vec::new();
    loop {
        let read = FuseReadIn {
            fh,
            offset: names.len() as u64,
            size: 512,
            read_flags: 0,
            lock_owner: 0,
            flags: 0,
            padding: 0,
        };
        let response = proc.handle_request(&build_request(&make_header(FUSE_READDIR, 1, 3), fuse::as_bytes(&read)));
        assert_eq!(response_error(&response), 0);
        let mut body = &response[OUT_HDR_SIZE..];
        if body.is_empty() {
            return names;
        }
        while !body.is_empty() {
            let entry: FuseDirent = fuse::read_struct(body).unwrap();
            let end = header_len + entry.namelen as usize;
            names.push(body[header_len..end].to_vec());
            assert_eq!(entry.off, names.len() as u64);
            body = &body[fuse::dirent_align(end)..];
        }
    }
}

#[test]
fn open_directories_share_one_listing_budget() {
    let dir = temp_share("budget-opendir");
    for index in 0..50 {
        std::fs::write(dir.join(format!("{index:0>200}")), b"").unwrap();
    }
    let mut proc = test_processor(&dir);
    let first = open_root(&mut proc).unwrap();
    let one = proc.file_handles.get_dir(first).unwrap().charged_bytes();
    proc.file_handles.set_dir_budget(one * 3 - 1);

    let second = open_root(&mut proc).unwrap();
    assert_eq!(
        open_root(&mut proc),
        Err(libc::ENOMEM),
        "a third listing would exceed the budget"
    );
    assert_eq!(list(&mut proc, first).len(), 52, "open handles keep working");

    close(&mut proc, second);
    assert!(open_root(&mut proc).is_ok(), "RELEASEDIR returns the budget");
}

#[test]
fn restore_recomputes_the_listing_budget() {
    let dir = temp_share("budget-restore");
    std::fs::write(dir.join("file"), b"").unwrap();
    let mut proc = test_processor(&dir);
    let fh = open_root(&mut proc).unwrap();
    let remaining = proc.file_handles.dir_budget_remaining();
    let names = list(&mut proc, fh);

    let encoded = proc.encode_checkpoint().unwrap();
    let mut restored = FuseProcessor::restore_checkpoint(&dir, false, &encoded).unwrap();
    assert_eq!(restored.file_handles.dir_budget_remaining(), remaining);
    assert_eq!(list(&mut restored, fh), names);
    close(&mut restored, fh);
    assert!(restored.file_handles.dir_budget_remaining() > remaining);
}

#[test]
fn a_full_inode_table_reports_no_memory_and_creates_nothing() {
    let dir = temp_share("budget-inodes");
    std::fs::write(dir.join("present"), b"").unwrap();
    let mut proc = test_processor(&dir);
    proc.inodes.set_max_bytes(0);

    let lookup = proc.handle_request(&build_request(&make_header(FUSE_LOOKUP, 1, 1), b"present\0"));
    assert_eq!(
        response_error(&lookup),
        -libc::ENOMEM,
        "an existing file is never reported missing"
    );

    let create = FuseCreateIn {
        flags: libc::O_RDWR as u32,
        mode: 0o644,
        umask: 0,
        open_flags: 0,
    };
    let mkdir = FuseMkdirIn { mode: 0o755, umask: 0 };
    let mknod = FuseMknodIn {
        mode: libc::S_IFREG | 0o644,
        rdev: 0,
        umask: 0,
        padding: 0,
    };
    for (opcode, fixed) in [
        (FUSE_CREATE, fuse::as_bytes(&create)),
        (FUSE_MKDIR, fuse::as_bytes(&mkdir)),
        (FUSE_MKNOD, fuse::as_bytes(&mknod)),
        (FUSE_SYMLINK, &[]),
    ] {
        let mut body = fixed.to_vec();
        body.extend_from_slice(b"new\0target\0");
        let response = proc.handle_request(&build_request(&make_header(opcode, 1, 2), &body));
        assert_eq!(response_error(&response), -libc::ENOMEM, "opcode {opcode}");
        assert!(
            std::fs::symlink_metadata(dir.join("new")).is_err(),
            "opcode {opcode} left an entry behind"
        );
    }
}

/// A renamed directory re-homes every path below it, so a longer name costs the
/// table once per cached file. That growth obeys the budget like any other.
#[test]
fn a_directory_rename_stays_inside_the_inode_budget() {
    let dir = temp_share("rename-budget");
    let mut proc = test_processor(&dir);
    std::fs::create_dir(dir.join("d")).unwrap();
    let tree = super::tests::lookup(&mut proc, 1, "d").unwrap();
    for index in 0..100 {
        std::fs::write(dir.join(format!("d/{index}")), b"").unwrap();
        super::tests::lookup(&mut proc, tree, &index.to_string()).unwrap();
    }
    let budget = proc.inodes.charged_bytes() + 4096;
    proc.inodes.set_max_bytes(budget);
    let mut rename = |from: &str, to: &str| {
        let mut body = fuse::as_bytes(&FuseRenameIn { newdir: 1 }).to_vec();
        body.extend_from_slice(format!("{from}\0{to}\0").as_bytes());
        let error = response_error(&proc.handle_request(&build_request(&make_header(FUSE_RENAME, 1, 1), &body)));
        (error, proc.inodes.charged_bytes())
    };

    let long = "n".repeat(200);
    let (error, charged) = rename("d", &long);
    assert!(charged <= budget, "table holds {charged} bytes, budget {budget}");
    assert_eq!(error, -libc::ENOMEM);
    assert!(
        dir.join("d/0").exists() && !dir.join(&long).exists(),
        "a refused rename moved the directory"
    );

    // 101 entries grow by 9 bytes each, which fits; a shorter name always does.
    assert_eq!(rename("d", "ten-chars-").0, 0);
    assert_eq!(rename("ten-chars-", "e").0, 0);
    assert!(dir.join("e/99").exists());
}

/// Restoring a checkpoint rebuilds the inode table from the saved entries, so
/// the restored paths must obey the same memory budget as live lookups.
#[test]
fn checkpoint_restore_stays_inside_the_inode_budget() {
    let dir = temp_share("restore-inode-budget");
    let mut proc = test_processor(&dir);
    for index in 0..32 {
        let name = format!("entry-{index:02}");
        std::fs::write(dir.join(&name), b"").unwrap();
        super::tests::lookup(&mut proc, 1, &name).unwrap();
    }
    let charged = proc.inodes.charged_bytes();
    let encoded = proc.encode_checkpoint().unwrap();

    let restored = FuseProcessor::restore_checkpoint(&dir, false, &encoded).unwrap();
    assert_eq!(restored.inodes.charged_bytes(), charged);

    let snapshot = VirtioFsBackendSnapshot::decode(&encoded).unwrap();
    let handles = std::collections::HashSet::new();

    for budget in [0, charged - 1] {
        let error = InodeTable::restore_with_max_bytes(&dir, &snapshot.inodes, &handles, budget)
            .err()
            .expect("over-budget checkpoint must be refused");
        assert!(error.to_string().contains("exceeds memory limit"), "{error:#}");
    }

    let exact = InodeTable::restore_with_max_bytes(&dir, &snapshot.inodes, &handles, charged).unwrap();
    assert_eq!(exact.charged_bytes(), charged);

    // An unheld file removed on the host while suspended is forgotten on restore
    // and no longer counts against the budget.
    std::fs::remove_file(dir.join("entry-00")).unwrap();
    let trimmed = InodeTable::restore_with_max_bytes(&dir, &snapshot.inodes, &handles, charged - 1).unwrap();
    assert!(trimmed.charged_bytes() < charged);
}
