use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::fs::symlink;
use std::path::Path;

use nix::sys::stat::Mode;

use super::*;

#[test]
fn create_dir_requires_an_unused_child_name() {
    let tree = tree();
    let name = OsStr::new("staging");
    tree.root.create_dir(name, 0o700).unwrap();
    let directory = tree.root.descend(name).unwrap();
    assert_eq!(directory.metadata().unwrap().mode() & 0o777, 0o700);
    assert_eq!(
        tree.root.create_dir(name, 0o755).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(directory.metadata().unwrap().mode() & 0o777, 0o700);
}

#[test]
fn inventory_metadata_stays_bound_to_opened_inodes() {
    let tree = tree();
    std::fs::write(tree.root_path.join("blob"), b"cached bytes").unwrap();
    let file = std::fs::metadata(tree.root_path.join("blob")).unwrap();
    let entry = tree.root.entries().unwrap().remove(0);
    assert_eq!(entry.identity.dev, file.dev());
    assert_eq!(entry.identity.ino, file.ino());
    assert_eq!(entry.allocated, file.blocks() * 512);

    let original = std::fs::metadata(&tree.root_path).unwrap();
    std::fs::rename(&tree.root_path, tree.outside.join("saved")).unwrap();
    symlink(&tree.outside, &tree.root_path).unwrap();
    let opened = tree.root.metadata().unwrap();
    assert_eq!((opened.dev(), opened.ino()), (original.dev(), original.ino()));
    assert_eq!(opened.blocks(), original.blocks());
}

#[test]
fn link_reads_are_relative_to_the_open_directory_after_an_ancestor_is_replaced() {
    let tree = tree();
    let original = tree.root_path.join("child");
    std::fs::create_dir(&original).unwrap();
    symlink("original-target", original.join("link")).unwrap();
    symlink("outside-target", tree.outside.join("link")).unwrap();
    let child = tree.root.descend(OsStr::new("child")).unwrap();
    std::fs::rename(&original, tree.root_path.join("saved")).unwrap();
    symlink(&tree.outside, &original).unwrap();
    assert_eq!(
        child.read_link(OsStr::new("link")).unwrap(),
        Some("original-target".into())
    );
    assert!(child.read_link(OsStr::new("../link")).is_err());
    assert_eq!(tree.root.read_link(OsStr::new("saved")).unwrap(), None);
}

struct Tree {
    _temporary: tempfile::TempDir,
    root: ContainedDir,
    root_path: PathBuf,
    outside: PathBuf,
}

fn tree() -> Tree {
    let temporary = tempfile::tempdir().unwrap();
    let root_path = temporary.path().join("workspace");
    let outside = temporary.path().join("outside");
    std::fs::create_dir_all(&root_path).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret"), b"secret").unwrap();
    let root = ContainedDir::open_root(&root_path).unwrap();
    Tree {
        _temporary: temporary,
        root,
        root_path,
        outside,
    }
}

#[test]
fn permission_modes_discard_non_permission_bits_portably() {
    assert_eq!(permission_mode(u32::MAX), permission_mode(0o7777));
}

#[test]
fn traversal_refuses_symlinks_at_every_depth() {
    let tree = tree();
    std::fs::create_dir(tree.root_path.join("real")).unwrap();
    symlink(&tree.outside, tree.root_path.join("outside-link")).unwrap();
    symlink("real", tree.root_path.join("inside-link")).unwrap();

    for relative in ["outside-link", "outside-link/deep", "inside-link"] {
        let error = tree.root.walk(Path::new(relative)).unwrap_err();
        assert!(is_symlink_refusal(&error), "{relative}: {error}");
    }
}

#[test]
fn creating_walk_never_crosses_or_replaces_a_symlink() {
    let tree = tree();
    symlink(&tree.outside, tree.root_path.join("link")).unwrap();

    let error = tree.root.walk_creating(Path::new("link/child"), 0o755).unwrap_err();
    assert!(is_symlink_refusal(&error), "{error}");
    assert!(!tree.outside.join("child").exists());

    let leaf = tree.root.walk_creating(Path::new("safe/deep"), 0o750).unwrap();
    assert_eq!(leaf.path(), tree.root_path.canonicalize().unwrap().join("safe/deep"));
}

#[test]
fn file_open_refuses_existing_and_dangling_symlinks() {
    let tree = tree();
    symlink(tree.outside.join("secret"), tree.root_path.join("existing")).unwrap();
    let absent_target = tree.outside.join("absent");
    symlink(&absent_target, tree.root_path.join("dangling")).unwrap();

    for name in ["existing", "dangling"] {
        let error = tree
            .root
            .open_file(OsStr::new(name), ContainedOpenOptions::write_create_truncate(0o644))
            .unwrap_err();
        assert!(is_symlink_refusal(&error), "{name}: {error}");
    }
    assert!(!absent_target.exists());
}

#[test]
fn regular_files_round_trip_through_constrained_options() {
    let tree = tree();
    let mut writer = tree
        .root
        .open_file(OsStr::new("hello"), ContainedOpenOptions::write_create_truncate(0o640))
        .unwrap();
    writer.write_all(b"world").unwrap();
    drop(writer);

    let mut reader = tree
        .root
        .open_file(OsStr::new("hello"), ContainedOpenOptions::read_only())
        .unwrap();
    let mut contents = String::new();
    reader.read_to_string(&mut contents).unwrap();
    assert_eq!(contents, "world");
}

#[test]
fn private_file_creation_is_exclusive_owner_only_and_directory_syncable() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let dir = ContainedDir::open_root(root.path()).unwrap();
    let file = dir.create_new_private_file(std::ffi::OsStr::new("generation")).unwrap();
    assert!(file.as_raw_fd() >= 0);
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert!(dir.create_new_private_file(std::ffi::OsStr::new("generation")).is_err());
    dir.sync().unwrap();
}

#[test]
fn existing_private_append_refuses_permissions_and_extra_links() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let dir = ContainedDir::open_root(root.path()).unwrap();
    let path = root.path().join("generation");
    std::fs::write(&path, b"bytes").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(dir.open_existing_private_append(OsStr::new("generation")).is_ok());

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(
        dir.open_existing_private_append(OsStr::new("generation"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::hard_link(&path, root.path().join("extra-link")).unwrap();
    assert_eq!(
        dir.open_existing_private_append(OsStr::new("generation"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn private_directory_validation_uses_the_opened_descriptor() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let private = root.path().join("private");
    std::fs::create_dir(&private).unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    let dir = ContainedDir::open_root(&private).unwrap();
    dir.validate_private().unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o750)).unwrap();
    assert_eq!(
        dir.validate_private().unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
fn special_files_are_refused_without_blocking() {
    let tree = tree();
    nix::unistd::mkfifo(&tree.root_path.join("pipe"), Mode::from_bits_truncate(0o600)).unwrap();

    let error = tree
        .root
        .open_file(OsStr::new("pipe"), ContainedOpenOptions::read_only())
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn entries_classify_but_never_follow_special_files() {
    let tree = tree();
    std::fs::create_dir(tree.root_path.join("directory")).unwrap();
    std::fs::write(tree.root_path.join("file"), b"data").unwrap();
    symlink(&tree.outside, tree.root_path.join("link")).unwrap();

    let kinds: std::collections::HashMap<_, _> = tree
        .root
        .entries()
        .unwrap()
        .into_iter()
        .map(|entry| (entry.name, entry.kind))
        .collect();
    assert_eq!(kinds[OsStr::new("directory")], EntryKind::Directory);
    assert_eq!(kinds[OsStr::new("file")], EntryKind::File);
    assert_eq!(kinds[OsStr::new("link")], EntryKind::Other);
}

#[test]
fn entry_kind_distinguishes_absence_files_and_links() {
    let tree = tree();
    std::fs::write(tree.root_path.join("file"), b"data").unwrap();
    symlink(&tree.outside, tree.root_path.join("link")).unwrap();

    assert_eq!(tree.root.entry_kind(OsStr::new("missing")).unwrap(), None);
    assert_eq!(tree.root.entry_kind(OsStr::new("file")).unwrap(), Some(EntryKind::File));
    assert_eq!(
        tree.root.entry_kind(OsStr::new("link")).unwrap(),
        Some(EntryKind::Other)
    );
}

#[test]
fn invalid_components_are_rejected_before_mutation() {
    let tree = tree();
    for name in ["", ".", "..", "a/b", "nul\0name"] {
        let error = tree.root.descend(OsStr::new(name)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{name:?}");
        assert!(tree
            .root
            .open_file(OsStr::new(name), ContainedOpenOptions::write_create(0o600))
            .is_err());
    }
    assert_eq!(tree.root.entries().unwrap().len(), 0);
}

#[test]
fn long_hostile_names_fail_without_mutating_the_tree() {
    let tree = tree();
    let long = "a".repeat(4096);
    assert!(tree
        .root
        .open_file(OsStr::new(&long), ContainedOpenOptions::write_create(0o600))
        .is_err());
    assert_eq!(tree.root.entries().unwrap().len(), 0);
}

#[test]
fn symlink_loops_and_directories_are_never_opened_as_files() {
    let tree = tree();
    symlink("loop", tree.root_path.join("loop")).unwrap();
    std::fs::create_dir(tree.root_path.join("directory")).unwrap();

    let loop_error = tree
        .root
        .open_file(OsStr::new("loop"), ContainedOpenOptions::read_only())
        .unwrap_err();
    assert!(is_symlink_refusal(&loop_error));
    assert!(tree
        .root
        .open_file(OsStr::new("directory"), ContainedOpenOptions::read_only())
        .is_err());
}

#[test]
fn listings_preserve_names_without_following_dangling_links() {
    check_listing_name(OsStr::new("name-☃"));
}

// APFS rejects invalid UTF-8 names at creation; Linux filesystems admit them.
#[cfg(target_os = "linux")]
#[test]
fn listings_preserve_non_utf8_names_without_following_dangling_links() {
    use std::os::unix::ffi::OsStrExt;
    check_listing_name(OsStr::from_bytes(b"name-\xff"));
}

fn check_listing_name(name: &OsStr) {
    let tree = tree();
    std::fs::write(tree.root_path.join(name), b"data").unwrap();
    symlink("absent", tree.root_path.join("dangling")).unwrap();

    let kinds: std::collections::HashMap<_, _> = tree
        .root
        .entries()
        .unwrap()
        .into_iter()
        .map(|entry| (entry.name, entry.kind))
        .collect();
    assert_eq!(kinds[name], EntryKind::File);
    assert_eq!(kinds[OsStr::new("dangling")], EntryKind::Other);
}

#[test]
fn not_directory_errno_is_classified_without_exposing_nix() {
    let tree = tree();
    std::fs::write(tree.root_path.join("file"), b"data").unwrap();
    let error = tree.root.descend(OsStr::new("file")).unwrap_err();
    assert!(is_not_directory(&error));
}

/// A writer controls mtime; it cannot control ctime or the inode. So an entry's
/// identity must move on a same-size edit even when mtime is put back, or a
/// comparison that trusts identity would miss the edit.
#[test]
fn entry_identity_moves_on_an_edit_even_when_mtime_is_restored() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("file");
    std::fs::write(&path, "before").unwrap();
    let dir = ContainedDir::open_root(root.path()).unwrap();
    let identity = |dir: &ContainedDir| {
        dir.entries()
            .unwrap()
            .into_iter()
            .find(|entry| entry.name == "file")
            .unwrap()
            .identity
    };
    let before = identity(&dir);
    // Past the filesystem's timestamp granularity, so ctime can move.
    std::thread::sleep(std::time::Duration::from_millis(20));

    std::fs::write(&path, "after!").unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::new(before.mtime.0 as u64, before.mtime.1 as u32))
        .unwrap();
    let after = identity(&dir);

    assert_eq!(after.size, before.size, "a same-size edit");
    assert_eq!(after.mtime, before.mtime, "with mtime restored");
    assert_ne!(after, before, "still changes the identity, through ctime");
}

#[test]
fn create_new_refuses_every_existing_entry_including_links() {
    let tree = tree();
    std::fs::write(tree.root_path.join("file"), b"keep").unwrap();
    symlink(tree.outside.join("target"), tree.root_path.join("dangling")).unwrap();
    for name in ["file", "dangling"] {
        let error = tree
            .root
            .open_file(OsStr::new(name), ContainedOpenOptions::write_create_new(0o600))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{name}: {error}");
    }
    assert!(
        !tree.outside.join("target").exists(),
        "a dangling link was not written through"
    );
    let mut fresh = tree
        .root
        .open_file(OsStr::new("fresh"), ContainedOpenOptions::write_create_new(0o640))
        .unwrap();
    fresh.write_all(b"new").unwrap();
    assert_eq!(std::fs::read(tree.root_path.join("fresh")).unwrap(), b"new");
}

#[test]
fn symlink_creation_stores_the_target_verbatim_and_never_replaces() {
    let tree = tree();
    tree.root
        .symlink(OsStr::new("link"), OsStr::new("../../etc/passwd"))
        .unwrap();
    assert_eq!(
        std::fs::read_link(tree.root_path.join("link")).unwrap(),
        Path::new("../../etc/passwd")
    );
    let error = tree.root.symlink(OsStr::new("link"), OsStr::new("other")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert!(tree.root.symlink(OsStr::new("../escape"), OsStr::new("x")).is_err());
}

#[test]
fn mode_reads_permission_bits_from_the_descriptor() {
    use std::os::unix::fs::PermissionsExt;
    let tree = tree();
    std::fs::create_dir(tree.root_path.join("dir")).unwrap();
    std::fs::set_permissions(tree.root_path.join("dir"), std::fs::Permissions::from_mode(0o750)).unwrap();
    assert_eq!(tree.root.descend(OsStr::new("dir")).unwrap().mode().unwrap(), 0o750);
}

#[test]
fn timestamp_updates_are_exact_descriptor_relative_and_never_follow_links() {
    let tree = tree();
    let file_path = tree.root_path.join("file");
    std::fs::write(&file_path, b"data").unwrap();
    tree.root
        .set_relative_times(
            Path::new("file"),
            FileTimeSpec::Exact {
                seconds: 1_234_567,
                nanoseconds: 123_456_789,
            },
            FileTimeSpec::Exact {
                seconds: 2_345_678,
                nanoseconds: 987_654_321,
            },
        )
        .unwrap();
    let metadata = std::fs::metadata(&file_path).unwrap();
    assert_eq!((metadata.atime(), metadata.atime_nsec()), (1_234_567, 123_456_789));
    assert_eq!((metadata.mtime(), metadata.mtime_nsec()), (2_345_678, 987_654_321));

    let target = tree.outside.join("target");
    std::fs::write(&target, b"outside").unwrap();
    let before = std::fs::metadata(&target).unwrap().modified().unwrap();
    symlink(&target, tree.root_path.join("link")).unwrap();
    tree.root
        .set_relative_times(Path::new("link"), FileTimeSpec::Now, FileTimeSpec::Now)
        .unwrap();
    assert_eq!(std::fs::metadata(&target).unwrap().modified().unwrap(), before);
}

#[test]
fn timestamp_updates_reject_invalid_paths_and_nanoseconds() {
    let tree = tree();
    std::fs::write(tree.root_path.join("file"), b"data").unwrap();
    assert!(tree
        .root
        .set_relative_times(Path::new("../file"), FileTimeSpec::Omit, FileTimeSpec::Now)
        .is_err());
    assert!(tree
        .root
        .set_relative_times(
            Path::new("file"),
            FileTimeSpec::Omit,
            FileTimeSpec::Exact {
                seconds: 1,
                nanoseconds: 1_000_000_000,
            },
        )
        .is_err());
}

#[test]
fn rename_moves_a_link_as_a_link_and_never_its_target() {
    let tree = tree();
    std::fs::write(tree.outside.join("secret"), b"host").unwrap();
    symlink(tree.outside.join("secret"), tree.root_path.join("image")).unwrap();
    std::fs::create_dir(tree.root_path.join("host")).unwrap();
    let host = tree.root.descend(OsStr::new("host")).unwrap();

    tree.root
        .rename_to(OsStr::new("image"), &host, OsStr::new("image"))
        .unwrap();

    assert_eq!(host.entry_kind(OsStr::new("image")).unwrap(), Some(EntryKind::Other));
    assert_eq!(std::fs::read(tree.outside.join("secret")).unwrap(), b"host");
    assert!(tree.root.entry_kind(OsStr::new("image")).unwrap().is_none());
    assert!(tree.root.rename_to(OsStr::new("../x"), &host, OsStr::new("y")).is_err());
    assert!(host
        .rename_to(OsStr::new("image"), &tree.root, OsStr::new("a/b"))
        .is_err());
}

#[test]
fn remove_non_directory_unlinks_files_and_links_but_never_follows() {
    let tree = tree();
    std::fs::write(tree.root_path.join("file"), b"guest").unwrap();
    std::fs::create_dir(tree.root_path.join("dir")).unwrap();
    std::fs::write(tree.outside.join("target"), b"keep").unwrap();
    symlink(tree.outside.join("target"), tree.root_path.join("link")).unwrap();

    tree.root.remove_non_directory(OsStr::new("file")).unwrap();
    // A link a writer put in place of a file goes; what it points at stays.
    tree.root.remove_non_directory(OsStr::new("link")).unwrap();
    assert!(tree.root.entry_kind(OsStr::new("file")).unwrap().is_none());
    assert!(tree.root.entry_kind(OsStr::new("link")).unwrap().is_none());
    assert_eq!(std::fs::read(tree.outside.join("target")).unwrap(), b"keep");

    assert!(tree.root.remove_non_directory(OsStr::new("dir")).is_err());
    assert!(tree.root_path.join("dir").is_dir());
    assert!(tree.root.remove_non_directory(OsStr::new("../target")).is_err());
    let missing = tree.root.remove_non_directory(OsStr::new("absent")).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
}

#[test]
fn remove_symlink_refuses_every_other_entry_type() {
    let tree = tree();
    std::fs::write(tree.root_path.join("file"), b"keep").unwrap();
    std::fs::create_dir(tree.root_path.join("dir")).unwrap();
    std::fs::write(tree.outside.join("target"), b"keep").unwrap();
    symlink(tree.outside.join("target"), tree.root_path.join("link")).unwrap();

    for name in ["file", "dir"] {
        let error = tree.root.remove_symlink(OsStr::new(name)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{name}: {error}");
    }
    tree.root.remove_symlink(OsStr::new("link")).unwrap();

    assert!(tree.root.entry_kind(OsStr::new("link")).unwrap().is_none());
    assert_eq!(std::fs::read(tree.outside.join("target")).unwrap(), b"keep");
    assert!(tree.root_path.join("file").is_file() && tree.root_path.join("dir").is_dir());
}

#[test]
fn listings_tell_a_symlink_from_other_special_entries() {
    let tree = tree();
    symlink(tree.outside.join("secret"), tree.root_path.join("link")).unwrap();
    nix::unistd::mkfifo(&tree.root_path.join("fifo"), Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
    std::fs::write(tree.root_path.join("file"), b"x").unwrap();

    let entries = tree.root.entries().unwrap();
    let find = |name: &str| entries.iter().find(|entry| entry.name == name).unwrap();

    assert!(find("link").is_symlink && find("link").kind == EntryKind::Other);
    assert!(!find("fifo").is_symlink && find("fifo").kind == EntryKind::Other);
    assert!(!find("file").is_symlink);
}

#[test]
fn tree_removal_deletes_links_as_links_and_never_their_targets() {
    let tree = tree();
    let doomed = tree.root_path.join("doomed");
    std::fs::create_dir_all(doomed.join("nested/deeper")).unwrap();
    std::fs::write(doomed.join("nested/deeper/file"), b"bytes").unwrap();
    symlink(&tree.outside, doomed.join("dir-link")).unwrap();
    symlink(tree.outside.join("secret"), doomed.join("nested/file-link")).unwrap();
    symlink("missing", doomed.join("dangling")).unwrap();

    tree.root.remove_tree(OsStr::new("doomed")).unwrap();

    assert!(std::fs::symlink_metadata(&doomed).is_err());
    assert_eq!(std::fs::read(tree.outside.join("secret")).unwrap(), b"secret");
}

#[test]
fn tree_removal_of_a_top_level_link_removes_only_the_link() {
    let tree = tree();
    symlink(&tree.outside, tree.root_path.join("link")).unwrap();

    tree.root.remove_tree(OsStr::new("link")).unwrap();

    assert!(std::fs::symlink_metadata(tree.root_path.join("link")).is_err());
    assert_eq!(std::fs::read(tree.outside.join("secret")).unwrap(), b"secret");
}

#[test]
fn tree_removal_reports_a_missing_entry_and_refuses_traversal_names() {
    let tree = tree();
    let error = tree.root.remove_tree(OsStr::new("absent")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    for name in ["..", ".", "a/b", ""] {
        assert!(tree.root.remove_tree(OsStr::new(name)).is_err(), "{name:?}");
    }
    assert!(tree.outside.join("secret").exists());
}

#[test]
fn hard_link_names_the_same_inode_below_another_directory() {
    let tree = tree();
    std::fs::write(tree.root_path.join("blob"), b"verified").unwrap();
    let to = ContainedDir::open_root(&tree.outside).unwrap();
    tree.root
        .hard_link(OsStr::new("blob"), &to, OsStr::new("copy"))
        .unwrap();
    let source = std::fs::metadata(tree.root_path.join("blob")).unwrap();
    let linked = std::fs::metadata(tree.outside.join("copy")).unwrap();
    assert_eq!((source.ino(), source.nlink()), (linked.ino(), 2));
    assert_eq!(std::fs::read(tree.outside.join("copy")).unwrap(), b"verified");
}

#[test]
fn hard_link_refuses_a_link_a_directory_and_an_existing_destination() {
    let tree = tree();
    std::fs::write(tree.outside.join("secret"), b"host secret").unwrap();
    symlink(tree.outside.join("secret"), tree.root_path.join("link")).unwrap();
    std::fs::create_dir(tree.root_path.join("directory")).unwrap();
    std::fs::write(tree.root_path.join("blob"), b"verified").unwrap();
    let to = ContainedDir::open_root(&tree.outside).unwrap();
    for name in ["link", "directory", "missing"] {
        assert!(
            tree.root.hard_link(OsStr::new(name), &to, OsStr::new(name)).is_err(),
            "{name}"
        );
        assert!(to.entry_kind(OsStr::new(name)).unwrap().is_none(), "{name} was linked");
    }
    // An existing destination, even a dangling link, is never replaced.
    symlink("/nowhere", tree.outside.join("planted")).unwrap();
    let error = tree
        .root
        .hard_link(OsStr::new("blob"), &to, OsStr::new("planted"))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        std::fs::read_link(tree.outside.join("planted")).unwrap(),
        Path::new("/nowhere")
    );
    assert!(tree
        .root
        .hard_link(OsStr::new("../blob"), &to, OsStr::new("x"))
        .is_err());
    assert!(tree
        .root
        .hard_link(OsStr::new("blob"), &to, OsStr::new("../x"))
        .is_err());
}

#[test]
fn only_filesystem_limits_count_as_a_link_that_cannot_be_made() {
    for errno in [
        Errno::EXDEV,
        Errno::EPERM,
        Errno::ENOTSUP,
        Errno::EOPNOTSUPP,
        Errno::EMLINK,
    ] {
        assert!(is_link_unsupported(&io::Error::from(errno)), "{errno}");
    }
    for errno in [Errno::EEXIST, Errno::ENOENT, Errno::EACCES, Errno::ELOOP] {
        assert!(!is_link_unsupported(&io::Error::from(errno)), "{errno}");
    }
}

#[test]
fn relative_mode_changes_stay_beneath_the_open_root() {
    let tree = tree();
    std::fs::create_dir_all(tree.root_path.join("nested/dir")).unwrap();
    std::fs::write(tree.root_path.join("nested/file"), b"data").unwrap();

    tree.root.set_relative_mode(Path::new("nested/file"), 0o751).unwrap();
    tree.root.set_relative_mode(Path::new("nested/dir"), 0o710).unwrap();

    assert_eq!(
        std::fs::metadata(tree.root_path.join("nested/file")).unwrap().mode() & 0o7777,
        0o751
    );
    assert_eq!(
        std::fs::metadata(tree.root_path.join("nested/dir")).unwrap().mode() & 0o7777,
        0o710
    );
}

#[test]
fn relative_mode_changes_refuse_links_and_traversal() {
    let tree = tree();
    let secret = tree.outside.join("secret");
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&secret, tree.root_path.join("link")).unwrap();
    symlink(&tree.outside, tree.root_path.join("dir-link")).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(tree.root_path.join("socket")).unwrap();

    for path in [
        "link",
        "dir-link/secret",
        "socket",
        "../outside/secret",
        "/tmp/file",
        "a/../b",
    ] {
        assert!(
            tree.root.set_relative_mode(Path::new(path), 0o777).is_err(),
            "accepted {path}"
        );
    }
    assert_eq!(std::fs::metadata(secret).unwrap().mode() & 0o7777, 0o600);
}

#[test]
fn explicit_no_follow_root_refuses_final_and_ancestor_links_without_creating_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("home")).unwrap();
    std::fs::create_dir(root.join("home/state")).unwrap();
    symlink(root.join("home"), root.join("alias")).unwrap();
    assert!(ContainedDir::open_root_no_follow(&root.join("home/state")).is_ok());
    assert!(ContainedDir::open_root_no_follow(&root.join("alias")).is_err());
    assert!(ContainedDir::open_root_no_follow(&root.join("alias/state")).is_err());
    assert!(ContainedDir::open_root_no_follow(&root.join("missing")).is_err());
    assert!(!root.join("missing").exists());
    assert!(ContainedDir::open_root_no_follow(Path::new("relative")).is_err());
    assert!(ContainedDir::open_root_no_follow(&root.join("home/../home")).is_err());
}

#[test]
fn owned_directory_validation_does_not_require_or_create0700() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    let held = ContainedDir::open_root_no_follow(&root).unwrap();
    let uid = super::super::process::current_uid();
    held.validate_owner_no_external_write(uid).unwrap();
    assert!(held.validate_owner_no_external_write(uid.wrapping_add(1)).is_err());
    assert_eq!(held.mode().unwrap(), 0o755);
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(held.validate_owner_no_external_write(uid).is_err());
    assert_eq!(held.mode().unwrap(), 0o777);
}

#[test]
fn directory_emptiness_observes_names_without_filtering_metadata() {
    use std::os::unix::fs::PermissionsExt;
    let tree = tree();
    assert!(tree.root.is_empty().unwrap());
    symlink("missing-target", tree.root_path.join(".unknown")).unwrap();
    assert!(!tree.root.is_empty().unwrap());
    assert!(
        !tree.root.is_empty().unwrap(),
        "a second probe must rewind its iterator"
    );
    std::fs::remove_file(tree.root_path.join(".unknown")).unwrap();
    std::fs::write(tree.root_path.join("saved"), b"original").unwrap();
    std::fs::set_permissions(&tree.root_path, std::fs::Permissions::from_mode(0o400)).unwrap();
    let observed = tree.root.is_empty();
    std::fs::set_permissions(&tree.root_path, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        !matches!(observed, Ok(true)),
        "a denied independent directory scan must never certify absence"
    );
}

#[test]
fn directory_emptiness_stays_with_the_opened_directory_after_replacement() {
    let tree = tree();
    std::fs::write(tree.root_path.join("saved"), b"original").unwrap();
    std::fs::rename(&tree.root_path, tree.outside.join("original")).unwrap();
    std::fs::create_dir(&tree.root_path).unwrap();
    assert!(!tree.root.is_empty().unwrap());
    assert!(ContainedDir::open_root(&tree.root_path).unwrap().is_empty().unwrap());
}

#[test]
fn reentrant_directory_observation_never_shares_the_outer_scan_offset() {
    let tree = tree();
    std::fs::write(tree.root_path.join("one"), b"one").unwrap();
    std::fs::write(tree.root_path.join("two"), b"two").unwrap();
    let mut visits = 0;
    tree.root
        .visit_entries(|_| {
            visits += 1;
            assert!(!tree.root.is_empty()?);
            assert_eq!(tree.root.entries()?.len(), 2);
            Ok(true)
        })
        .unwrap();
    assert_eq!(visits, 2);
}
