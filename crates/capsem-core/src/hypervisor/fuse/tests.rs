use super::*;
use std::path::PathBuf;

fn temp_share(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("capsem-fuse-test").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// read_struct safety

#[test]
fn read_struct_short_buffer_returns_none() {
    let bytes = [0u8; 4]; // FuseOutHeader is 16 bytes
    assert!(read_struct::<FuseOutHeader>(&bytes).is_none());
}

#[test]
fn read_struct_empty_buffer_returns_none() {
    assert!(read_struct::<FuseOutHeader>(&[]).is_none());
}

#[test]
fn read_struct_exact_size_succeeds() {
    let bytes = [0u8; 16]; // exactly size_of::<FuseOutHeader>()
    assert!(read_struct::<FuseOutHeader>(&bytes).is_some());
}

// Response construction

#[test]
fn error_response_format() {
    let resp = error_response(42, -libc::ENOENT);
    assert_eq!(resp.len(), 16);
    let header: FuseOutHeader = read_struct(&resp).unwrap();
    assert_eq!(header.len, 16);
    assert_eq!(header.error, -libc::ENOENT);
    assert_eq!(header.unique, 42);
}

#[test]
fn success_response_with_data() {
    let resp = success_response(99, &[1, 2, 3, 4]);
    assert_eq!(resp.len(), 20);
    let header: FuseOutHeader = read_struct(&resp).unwrap();
    assert_eq!(header.len, 20);
    assert_eq!(header.error, 0);
    assert_eq!(&resp[16..], &[1, 2, 3, 4]);
}

#[test]
fn success_response_empty_body() {
    let resp = success_response(1, &[]);
    assert_eq!(resp.len(), 16);
}

// Name extraction

#[test]
fn extract_name_null_terminated() {
    assert_eq!(extract_name(b"hello\0world"), Some(b"hello".as_slice()));
}
#[test]
fn extract_name_no_null() {
    assert_eq!(extract_name(b"hello"), Some(b"hello".as_slice()));
}
#[test]
fn extract_name_empty_returns_none() {
    assert!(extract_name(b"").is_none());
    assert!(extract_name(b"\0").is_none());
}
#[test]
fn two_names_works() {
    let (a, b) = extract_two_names(b"old\0new\0").unwrap();
    assert_eq!(a, b"old");
    assert_eq!(b, b"new");
}
#[test]
fn two_names_no_second_null() {
    let (a, b) = extract_two_names(b"old\0new").unwrap();
    assert_eq!(a, b"old");
    assert_eq!(b, b"new");
}

// Dirent alignment

#[test]
fn dirent_align_already() {
    assert_eq!(dirent_align(24), 24);
}
#[test]
fn dirent_align_rounds() {
    assert_eq!(dirent_align(25), 32);
}
#[test]
fn dirent_align_zero() {
    assert_eq!(dirent_align(0), 0);
}

// Directory entry types

#[test]
fn dtype_follows_the_entry_not_a_link_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("file"), b"").unwrap();
    std::fs::create_dir(root.join("dir")).unwrap();
    std::os::unix::fs::symlink("dir", root.join("link")).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(root.join("socket")).unwrap();
    let mut types: Vec<_> = std::fs::read_dir(root)
        .unwrap()
        .flatten()
        .map(|entry| (entry.file_name(), file_type_to_dtype(entry.file_type().unwrap())))
        .collect();
    types.sort();
    let types: Vec<_> = types.into_iter().map(|(_, type_)| type_).collect();
    assert_eq!(types, [DT_DIR, DT_REG, DT_LNK, DT_UNKNOWN]);
}

// metadata_to_fuse_attr

#[test]
fn attr_regular_file() {
    let dir = temp_share("meta-reg");
    std::fs::write(dir.join("test.txt"), b"hello world").unwrap();
    let meta = std::fs::metadata(dir.join("test.txt")).unwrap();
    let attr = metadata_to_fuse_attr(42, &meta, &caller(0, 0));
    assert_eq!(attr.ino, 42);
    assert_eq!(attr.size, 11);
    assert_ne!(attr.mode & S_IFREG, 0);
    assert_eq!((attr.uid, attr.gid), (0, 0), "VM root owns what it reads");
}

/// One inode has one owner across VM and workload requests. The workload's
/// mount maps that stable VM owner to the image user.
#[test]
fn attr_ownership_is_stable_across_callers() {
    let dir = temp_share("meta-caller");
    std::fs::write(dir.join("test.txt"), b"x").unwrap();
    let meta = std::fs::metadata(dir.join("test.txt")).unwrap();
    for (uid, gid) in [(0, 0), (1000, 1000), (1000, 100), (65534, 65534)] {
        let attr = metadata_to_fuse_attr(7, &meta, &caller(uid, gid));
        assert_eq!((attr.uid, attr.gid), (0, 0));
        assert_eq!(
            attr.mode,
            meta.mode(),
            "ownership mapping must preserve permission bits"
        );
    }
}

fn caller(uid: u32, gid: u32) -> FuseInHeader {
    FuseInHeader {
        len: 0,
        opcode: 0,
        unique: 1,
        nodeid: 1,
        uid,
        gid,
        pid: 1,
        padding: 0,
    }
}

#[test]
fn attr_directory() {
    let dir = temp_share("meta-dir");
    let meta = std::fs::metadata(&dir).unwrap();
    let attr = metadata_to_fuse_attr(1, &meta, &caller(0, 0));
    assert_ne!(attr.mode & S_IFDIR, 0);
}
