//! Random request sequences from a guest that ignores the protocol: wrong
//! order, reused and invented node and handle numbers, cut-short bodies, and
//! names and links that point outside the share.

use super::tests::{build_request, make_header, temp_share, test_processor};
use super::*;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

const SECRET: &[u8] = b"host-only contents";
const OUT_HEADER: usize = std::mem::size_of::<FuseOutHeader>();

/// Every opcode the server answers and the size of its fixed part.
const OPERATIONS: &[(u32, usize)] = &[
    (FUSE_INIT, std::mem::size_of::<FuseInitIn>()),
    (FUSE_LOOKUP, 0),
    (FUSE_FORGET, std::mem::size_of::<FuseForgetIn>()),
    (FUSE_BATCH_FORGET, std::mem::size_of::<FuseBatchForgetIn>()),
    (FUSE_GETATTR, 0),
    (FUSE_SETATTR, std::mem::size_of::<FuseSetAttrIn>()),
    (FUSE_READLINK, 0),
    (FUSE_SYMLINK, 0),
    (FUSE_MKNOD, std::mem::size_of::<FuseMknodIn>()),
    (FUSE_MKDIR, std::mem::size_of::<FuseMkdirIn>()),
    (FUSE_UNLINK, 0),
    (FUSE_RMDIR, 0),
    (FUSE_RENAME, std::mem::size_of::<FuseRenameIn>()),
    (FUSE_RENAME2, std::mem::size_of::<FuseRename2In>()),
    (FUSE_LINK, std::mem::size_of::<FuseLinkIn>()),
    (FUSE_OPEN, std::mem::size_of::<FuseOpenIn>()),
    (FUSE_READ, std::mem::size_of::<FuseReadIn>()),
    (FUSE_WRITE, std::mem::size_of::<FuseWriteIn>()),
    (FUSE_CREATE, std::mem::size_of::<FuseCreateIn>()),
    (FUSE_RELEASE, std::mem::size_of::<FuseReleaseIn>()),
    (FUSE_FSYNC, 16),
    (FUSE_FSYNCDIR, 16),
    (FUSE_FLUSH, 24),
    (FUSE_OPENDIR, 0),
    (FUSE_READDIR, std::mem::size_of::<FuseReadIn>()),
    (FUSE_RELEASEDIR, std::mem::size_of::<FuseReleaseIn>()),
    (FUSE_STATFS, 0),
    (FUSE_LSEEK, 24),
    (4242, 8),
];

/// Small numbers name something that exists; the others are never handed out.
fn number() -> impl Strategy<Value = u32> {
    prop_oneof![6 => 0u32..8, 1 => Just(0o644u32), 1 => Just(u32::MAX), 1 => any::<u32>()]
}

fn name(outside: PathBuf) -> impl Strategy<Value = Vec<u8>> {
    let escape = outside.as_os_str().as_bytes().to_vec();
    let secret = outside.join("secret").as_os_str().as_bytes().to_vec();
    prop_oneof![
        6 => prop::sample::select(vec![b"a".to_vec(), b"b".to_vec(), b"dir".to_vec(), b"link".to_vec()]),
        4 => prop::sample::select(vec![
            escape,
            secret,
            b".".to_vec(),
            b"..".to_vec(),
            b"../random-outside/secret".to_vec(),
            b"dir/../../random-outside/secret".to_vec(),
            b"link/secret".to_vec(),
            Vec::new(),
            vec![b'n'; 300],
            vec![0xff, 0xfe],
        ]),
    ]
}

#[derive(Debug, Clone)]
struct Request {
    operation: usize,
    nodeid: u64,
    words: Vec<u32>,
    names: [Vec<u8>; 2],
    keep: usize,
}

fn request(outside: &Path) -> impl Strategy<Value = Request> {
    (
        0..OPERATIONS.len(),
        prop_oneof![8 => 0u64..8, 1 => any::<u64>()],
        prop::collection::vec(number(), 24),
        [name(outside.to_path_buf()), name(outside.to_path_buf())],
        prop_oneof![9 => Just(usize::MAX), 1 => 0usize..120],
    )
        .prop_map(|(operation, nodeid, words, names, keep)| Request {
            operation,
            nodeid,
            words,
            names,
            keep,
        })
}

impl Request {
    fn bytes(&self) -> Vec<u8> {
        let (opcode, fixed) = OPERATIONS[self.operation];
        // 64-bit fields are mostly small: the high half is usually zero.
        let mut body: Vec<u8> = self.words.iter().flat_map(|word| word.to_le_bytes()).collect();
        for high in body.chunks_exact_mut(8) {
            if high[4] < 8 {
                high[4..].fill(0);
            }
        }
        body.truncate(fixed);
        for name in &self.names {
            body.extend_from_slice(name);
            body.push(0);
        }
        let mut request = build_request(&make_header(opcode, self.nodeid, 7), &body);
        request.truncate(self.keep);
        request
    }
}

/// Everything under the host directory that no request may change.
fn host_state(outside: &Path) -> Vec<(PathBuf, u32, u64, Vec<u8>)> {
    use std::os::unix::fs::MetadataExt as _;
    let mut paths = vec![outside.to_path_buf()];
    paths.extend(std::fs::read_dir(outside).unwrap().map(|entry| entry.unwrap().path()));
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let metadata = path.symlink_metadata().unwrap();
            let contents = std::fs::read(&path).unwrap_or_default();
            (path, metadata.mode(), metadata.nlink(), contents)
        })
        .collect()
}

/// The guest may have taken away its own permissions; the next case still has
/// to remove what it left.
fn restore_access(directory: &Path) {
    std::fs::set_permissions(directory, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    for entry in std::fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            restore_access(&entry.path());
        }
    }
}

#[test]
fn random_requests_get_whole_answers_and_never_reach_outside_the_share() {
    let share = temp_share("random-share");
    let outside = temp_share("random-outside");
    std::fs::write(outside.join("secret"), SECRET).unwrap();
    let before = host_state(&outside);

    // The seed is fixed, so a failure repeats; proptest prints the smallest
    // sequence that shows it.
    let config = ProptestConfig {
        cases: 200,
        rng_seed: RngSeed::Fixed(0x0ca9_5e81),
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    proptest!(config, |(requests in prop::collection::vec(request(&outside), 1..60))| {
        restore_access(&share);
        std::fs::remove_dir_all(&share).unwrap();
        std::fs::create_dir_all(share.join("dir")).unwrap();
        std::fs::write(share.join("a"), b"guest contents").unwrap();
        std::os::unix::fs::symlink(&outside, share.join("link")).unwrap();
        let mut proc = test_processor(&share);
        for request in &requests {
            let response = proc.handle_request(&request.bytes());
            if !response.is_empty() {
                let header: FuseOutHeader = fuse::read_struct(&response).unwrap();
                prop_assert_eq!(header.len as usize, response.len());
                prop_assert!(header.error <= 0 && header.error > -4096, "errno {}", header.error);
                prop_assert!(header.error == 0 || response.len() == OUT_HEADER);
                prop_assert!(response.len() <= OUT_HEADER + MAX_READ_SIZE as usize);
            }
            prop_assert!(!response.windows(SECRET.len()).any(|window| window == SECRET));
        }
        prop_assert_eq!(&host_state(&outside), &before);
        restore_access(&share);
        // What the guest left behind can still be suspended and resumed, or
        // is refused; it never restores as something else.
        if let Ok(encoded) = proc.encode_checkpoint() {
            if let Ok(mut restored) = FuseProcessor::restore_checkpoint(&share, false, &encoded) {
                prop_assert_eq!(restored.encode_checkpoint().unwrap(), encoded);
            }
        }
    });
}

#[test]
fn a_damaged_checkpoint_state_is_refused_or_stays_inside_the_share() {
    let share = temp_share("damaged-share");
    std::fs::create_dir(share.join("dir")).unwrap();
    std::fs::write(share.join("dir/file"), b"contents").unwrap();
    let mut proc = test_processor(&share);
    let dir = super::tests::lookup(&mut proc, 1, "dir").unwrap();
    let file = super::tests::lookup(&mut proc, dir, "file").unwrap();
    super::tests::open_file(&mut proc, file, libc::O_RDWR as u32).unwrap();
    super::tests::open_dir(&mut proc, dir).unwrap();
    let encoded = proc.encode_checkpoint().unwrap();

    for length in 0..encoded.len() {
        assert!(FuseProcessor::restore_checkpoint(&share, false, &encoded[..length]).is_err());
    }
    for position in 0..encoded.len() {
        for value in [0, 1, 0x7f, 0xff] {
            let mut damaged = encoded.clone();
            damaged[position] = value;
            let Ok(restored) = FuseProcessor::restore_checkpoint(&share, false, &damaged) else {
                continue;
            };
            for ino in 0..8 {
                if let Some(path) = restored.inodes.get(ino) {
                    assert!(
                        path.starts_with(&restored.root_path),
                        "byte {position}: {}",
                        path.display()
                    );
                }
            }
        }
    }
}
