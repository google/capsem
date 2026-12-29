use super::*;
use std::path::PathBuf;

fn temp_share(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("capsem-fuse-test").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

// Inode table operations

#[test]
fn root_is_1() {
    let dir = temp_share("inode-root");
    let table = InodeTable::new(&dir).unwrap();
    assert!(table.get(1).is_some());
}

#[test]
fn root_entry_is_contained_until_replaced_by_an_outside_symlink() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("root");
    let outside = base.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let root = root.canonicalize().unwrap();
    let table = InodeTable::new(&root).unwrap();

    assert!(table.is_contained_entry(&root), "the share root is its own boundary");
    std::fs::remove_dir(&root).unwrap();
    std::os::unix::fs::symlink(&outside, &root).unwrap();
    assert!(!table.is_contained_entry(&root), "a replaced root must be refused");
}

#[test]
fn lookup_creates_inode() {
    let dir = temp_share("inode-lookup");
    std::fs::write(dir.join("hello.txt"), b"world").unwrap();
    let mut table = InodeTable::new(&dir).unwrap();
    let ino = table.lookup(1, b"hello.txt").unwrap();
    assert!(ino >= 2);
    assert!(table.get(ino).is_some());
}

#[test]
fn lookup_same_name_same_inode() {
    let dir = temp_share("inode-same");
    std::fs::write(dir.join("file.txt"), b"data").unwrap();
    let mut table = InodeTable::new(&dir).unwrap();
    let ino1 = table.lookup(1, b"file.txt").unwrap();
    let ino2 = table.lookup(1, b"file.txt").unwrap();
    assert_eq!(ino1, ino2);
}

#[test]
fn invalidated_name_gets_a_new_inode_after_recreation() {
    let dir = temp_share("inode-recreate");
    std::fs::write(dir.join("file.txt"), b"first").unwrap();
    let mut table = InodeTable::new(&dir).unwrap();
    let old = table.lookup(1, b"file.txt").unwrap();
    std::fs::remove_file(dir.join("file.txt")).unwrap();
    table.invalidate_file(&dir.join("file.txt"));
    std::fs::write(dir.join("file.txt"), b"second").unwrap();
    let new = table.lookup(1, b"file.txt").unwrap();
    assert_ne!(old, new);
    assert!(table.get(old).is_none());
    assert_eq!(**table.get(new).unwrap(), *dir.join("file.txt"));
}

#[test]
fn lookup_preserves_symlink_with_absolute_target() {
    let dir = temp_share("inode-symlink-absolute");
    std::os::unix::fs::symlink("/etc/passwd", dir.join("link")).unwrap();
    let mut table = InodeTable::new(&dir).unwrap();

    let ino = table.lookup(1, b"link").unwrap();

    assert_eq!(**table.get(ino).unwrap(), *dir.join("link"));
}

#[test]
fn lookup_preserves_broken_symlink() {
    let dir = temp_share("inode-symlink-broken");
    std::os::unix::fs::symlink("missing-target", dir.join("link")).unwrap();
    let mut table = InodeTable::new(&dir).unwrap();

    let ino = table.lookup(1, b"link").unwrap();

    assert_eq!(**table.get(ino).unwrap(), *dir.join("link"));
}

#[test]
fn lookup_bumps_refcount() {
    let dir = temp_share("inode-refcount");
    std::fs::write(dir.join("file.txt"), b"data").unwrap();
    let mut table = InodeTable::new(&dir).unwrap();
    let ino = table.lookup(1, b"file.txt").unwrap();
    table.lookup(1, b"file.txt").unwrap();
    table.forget(ino, 1);
    assert!(table.get(ino).is_some());
    table.forget(ino, 1);
    assert!(table.get(ino).is_none());
}

#[test]
fn forget_removes_at_zero() {
    let dir = temp_share("inode-forget");
    std::fs::write(dir.join("file.txt"), b"data").unwrap();
    let mut table = InodeTable::new(&dir).unwrap();
    let ino = table.lookup(1, b"file.txt").unwrap();
    table.forget(ino, 1);
    assert!(table.get(ino).is_none());
}

#[test]
fn forget_root_noop() {
    let dir = temp_share("inode-forget-root");
    let mut table = InodeTable::new(&dir).unwrap();
    table.forget(1, u64::MAX);
    assert!(table.get(1).is_some());
}

#[test]
fn forget_saturates() {
    let dir = temp_share("inode-saturate");
    std::fs::write(dir.join("file.txt"), b"data").unwrap();
    let mut table = InodeTable::new(&dir).unwrap();
    let ino = table.lookup(1, b"file.txt").unwrap();
    table.forget(ino, 100);
    assert!(table.get(ino).is_none());
}

#[test]
fn nonexistent_returns_none() {
    let dir = temp_share("inode-noent");
    let mut table = InodeTable::new(&dir).unwrap();
    assert!(table.lookup(1, b"nonexistent.txt").is_err());
}

// Path traversal security (adversarial)

#[test]
fn rejects_dotdot() {
    let dir = temp_share("path-dotdot");
    assert!(InodeTable::new(&dir).unwrap().lookup(1, b"..").is_err());
}

#[test]
fn rejects_dot() {
    let dir = temp_share("path-dot");
    assert!(InodeTable::new(&dir).unwrap().lookup(1, b".").is_err());
}

#[test]
fn rejects_slash() {
    let dir = temp_share("path-slash");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/file.txt"), b"data").unwrap();
    assert!(InodeTable::new(&dir).unwrap().lookup(1, b"sub/file.txt").is_err());
}

#[test]
fn rejects_null() {
    let dir = temp_share("path-null");
    assert!(InodeTable::new(&dir).unwrap().lookup(1, b"file\0.txt").is_err());
}

#[test]
fn rejects_empty() {
    let dir = temp_share("path-empty");
    assert!(InodeTable::new(&dir).unwrap().lookup(1, b"").is_err());
}

#[test]
fn preserves_absolute_symlink_target_without_following_it() {
    let dir = temp_share("path-symlink-escape");
    std::os::unix::fs::symlink("/etc/passwd", dir.join("escape")).unwrap();
    let mut table = InodeTable::new(&dir).unwrap();

    let ino = table.lookup(1, b"escape").unwrap();

    assert_eq!(**table.get(ino).unwrap(), *dir.join("escape"));
}

#[test]
fn preserves_symlink_to_directory_outside_share_without_following_it() {
    let dir = temp_share("path-chain-escape");
    std::os::unix::fs::symlink("/tmp", dir.join("link")).unwrap();
    let mut table = InodeTable::new(&dir).unwrap();

    let ino = table.lookup(1, b"link").unwrap();

    assert_eq!(**table.get(ino).unwrap(), *dir.join("link"));
}

#[test]
fn allows_regular_file() {
    let dir = temp_share("path-regular");
    std::fs::write(dir.join("ok.txt"), b"fine").unwrap();
    assert!(InodeTable::new(&dir).unwrap().lookup(1, b"ok.txt").is_ok());
}

#[test]
fn allows_dotfile() {
    let dir = temp_share("path-dotfile");
    std::fs::write(dir.join(".hidden"), b"secret").unwrap();
    assert!(InodeTable::new(&dir).unwrap().lookup(1, b".hidden").is_ok());
}

#[test]
fn allows_subdirectory_traversal() {
    let dir = temp_share("path-subdir");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/file.txt"), b"data").unwrap();
    let mut table = InodeTable::new(&dir).unwrap();
    let sub_ino = table.lookup(1, b"sub").unwrap();
    assert!(table.lookup(sub_ino, b"file.txt").is_ok());
}

#[cfg(unix)]
#[test]
fn contained_target_rejects_symlink_escaping_the_share() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let outside = dir.path().join("secret.txt");
    std::fs::write(&outside, b"secret").unwrap();
    let table = InodeTable::new(&root).unwrap();

    // A guest symlink inside the share pointing outside it must not resolve to
    // the host file (which do_open would otherwise follow and open).
    let escape = root.join("escape");
    std::os::unix::fs::symlink(&outside, &escape).unwrap();
    assert!(
        table.contained_target(&escape).is_none(),
        "a symlink resolving outside the share must be refused"
    );

    // An in-share regular file resolves fine.
    let inside = root.join("ok.txt");
    std::fs::write(&inside, b"ok").unwrap();
    assert!(table.contained_target(&inside).is_some());
}

// Table budget and path index

#[test]
fn a_full_table_refuses_new_names_but_still_serves_known_ones() {
    let dir = temp_share("inode-full");
    for name in ["a", "b"] {
        std::fs::write(dir.join(name), b"").unwrap();
    }
    let mut table = InodeTable::new(&dir).unwrap();
    let a = table.lookup(1, b"a").unwrap();
    table.set_max_bytes(table.charged_bytes);
    assert_eq!(table.lookup(1, b"b"), Err(libc::ENOMEM));
    assert_eq!(table.ensure_room(), Err(libc::ENOMEM));
    assert_eq!(table.lookup(1, b"missing"), Err(libc::ENOENT));
    assert_eq!(table.lookup(1, b"a"), Ok(a));
    table.forget(a, 2);
    assert!(table.lookup(1, b"b").is_ok(), "FORGET returns the budget");
}

#[test]
fn charges_and_index_follow_every_way_an_entry_leaves() {
    let dir = temp_share("inode-charges");
    std::fs::create_dir_all(dir.join("d/sub")).unwrap();
    std::fs::write(dir.join("d/sub/f"), b"").unwrap();
    std::fs::write(dir.join("other"), b"").unwrap();
    let mut table = InodeTable::new(&dir).unwrap();
    let root_only = table.charged_bytes;
    let d = table.lookup(1, b"d").unwrap();
    let sub = table.lookup(d, b"sub").unwrap();
    let f = table.lookup(sub, b"f").unwrap();
    let other = table.lookup(1, b"other").unwrap();

    std::fs::rename(dir.join("d"), dir.join("moved")).unwrap();
    table.rename_path(&dir.join("d"), &dir.join("moved"));
    assert_eq!(**table.get(f).unwrap(), *dir.join("moved/sub/f"));
    assert_eq!(table.lookup(sub, b"f"), Ok(f), "the index moved with the tree");

    std::fs::rename(dir.join("other"), dir.join("moved/sub/f")).unwrap();
    table.rename_path(&dir.join("other"), &dir.join("moved/sub/f"));
    assert!(table.get(f).is_none(), "the replaced file's inode is gone");
    assert_eq!(table.lookup(sub, b"f"), Ok(other));

    table.invalidate_tree(&dir.join("moved"));
    assert_eq!((table.entries.len(), table.by_path.len()), (1, 1));
    assert_eq!(table.charged_bytes, root_only);
}

/// The host may edit the workspace while the session is suspended. A name the
/// guest only had cached follows its path, as it does while the guest runs; it
/// must not cost the session.
#[test]
fn restore_follows_host_edits_to_cached_names() {
    let dir = temp_share("restore-host-edits");
    std::fs::create_dir_all(dir.join("moved/child")).unwrap();
    for name in ["kept", "replaced", "retyped", "removed", "held"] {
        std::fs::write(dir.join(name), b"before").unwrap();
    }
    let mut table = InodeTable::new(&dir).unwrap();
    let [kept, replaced, retyped, removed, held, moved] = ["kept", "replaced", "retyped", "removed", "held", "moved"]
        .map(|name| table.lookup(1, name.as_bytes()).unwrap());
    let child = table.lookup(moved, b"child").unwrap();
    let handles = HashSet::from([held]);
    let snapshot = table.checkpoint(&handles).unwrap();

    std::fs::write(dir.join("editor-temporary"), b"after").unwrap();
    std::fs::rename(dir.join("editor-temporary"), dir.join("replaced")).unwrap();
    std::fs::remove_file(dir.join("removed")).unwrap();
    std::fs::remove_file(dir.join("retyped")).unwrap();
    std::fs::create_dir(dir.join("retyped")).unwrap();
    std::fs::rename(dir.join("moved"), dir.join("elsewhere")).unwrap();

    let mut restored = InodeTable::restore(&dir, &snapshot, &handles).unwrap();
    for retained in [kept, replaced, held] {
        assert!(restored.get(retained).is_some(), "inode {retained} was lost");
    }
    for forgotten in [retyped, removed, moved, child] {
        assert!(restored.get(forgotten).is_none(), "stale inode {forgotten} survived");
    }
    let fresh = restored.lookup(1, b"retyped").unwrap();
    assert!(fresh >= snapshot.next_ino, "a directory reused file inode {fresh}");
}

#[test]
fn restore_refuses_a_changed_name_the_guest_holds_open() {
    let dir = temp_share("restore-held-edit");
    std::fs::write(dir.join("held"), b"before").unwrap();
    let mut table = InodeTable::new(&dir).unwrap();
    let handles = HashSet::from([table.lookup(1, b"held").unwrap()]);
    let snapshot = table.checkpoint(&handles).unwrap();
    // Moved, not deleted: a disk may give a deleted file's number to the next one.
    std::fs::rename(dir.join("held"), dir.join("aside")).unwrap();
    let error = InodeTable::restore(&dir, &snapshot, &handles).err().unwrap();
    assert!(error.to_string().contains("is missing"), "{error:#}");
    std::fs::write(dir.join("held"), b"after").unwrap();
    let error = InodeTable::restore(&dir, &snapshot, &handles).err().unwrap();
    assert!(error.to_string().contains("identity changed"), "{error:#}");
}

#[test]
fn restore_enforces_the_memory_budget() {
    let dir = temp_share("restore-budget");
    for name in ["a", "b"] {
        std::fs::write(dir.join(name), b"").unwrap();
    }
    let mut table = InodeTable::new(&dir).unwrap();
    for name in [b"a", b"b"] {
        table.lookup(1, name).unwrap();
    }
    let handles = HashSet::new();
    let snapshot = table.checkpoint(&handles).unwrap();

    let restored = InodeTable::restore(&dir, &snapshot, &handles).unwrap();
    assert_eq!(restored.max_bytes, MAX_TABLE_BYTES);
    assert_eq!(restored.charged_bytes, table.charged_bytes);

    let error = InodeTable::restore_with_max_bytes(&dir, &snapshot, &handles, table.charged_bytes - 1)
        .err()
        .expect("over-budget checkpoint must be refused");
    assert!(error.to_string().contains("exceeds memory limit"), "{error:#}");

    let exact = InodeTable::restore_with_max_bytes(&dir, &snapshot, &handles, table.charged_bytes).unwrap();
    assert_eq!(exact.charged_bytes, table.charged_bytes);
}
