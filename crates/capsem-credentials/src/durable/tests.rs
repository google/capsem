use super::*;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[cfg(unix)]
fn mode_of(path: &std::path::Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn write_secret_file_creates_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credential-store.json");
    write_secret_file(&path, b"{}").unwrap();
    assert_eq!(
        mode_of(&path),
        0o600,
        "plaintext secret store must be created owner-only, never briefly 0644"
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"{}");
}

#[cfg(unix)]
#[test]
fn write_secret_file_downgrades_permissive_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credential-store.json");
    std::fs::write(&path, b"stale").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
    write_secret_file(&path, b"{\"k\":\"v\"}").unwrap();
    assert_eq!(mode_of(&path), 0o600);
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"k\":\"v\"}");
}

#[cfg(unix)]
#[test]
fn write_secret_file_leaves_no_temp_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credential-store.json");
    write_secret_file(&path, b"{}").unwrap();
    let leftovers: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name != "credential-store.json")
        .collect();
    assert!(
        leftovers.is_empty(),
        "atomic write must not leave temp files: {leftovers:?}"
    );
}

#[cfg(unix)]
#[test]
fn write_secret_file_never_follows_a_predictable_temp_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credential-store.json");
    let victim = dir.path().join("victim");
    std::fs::write(&victim, b"untouched").unwrap();
    let predictable = dir
        .path()
        .join(format!(".credential-store.json.tmp.{}", std::process::id()));
    std::os::unix::fs::symlink(&victim, predictable).unwrap();

    write_secret_file(&path, b"secret").unwrap();

    assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
    assert!(!std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read(&path).unwrap(), b"secret");
}

#[cfg(unix)]
#[test]
fn concurrent_secret_writes_never_share_a_temp_file() {
    use std::sync::{Arc, Barrier};

    let dir = tempfile::tempdir().unwrap();
    let path = Arc::new(dir.path().join("credential-store.json"));
    let writers = 16;
    let barrier = Arc::new(Barrier::new(writers));
    let mut handles = Vec::with_capacity(writers);
    for index in 0..writers {
        let path = Arc::clone(&path);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            let payload = format!("secret-{index}");
            barrier.wait();
            write_secret_file(&path, payload.as_bytes()).map(|()| payload)
        }));
    }
    let payloads: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap().unwrap())
        .collect();

    let final_value = std::fs::read_to_string(path.as_ref()).unwrap();
    assert!(payloads.contains(&final_value));
}

/// Set by [`two_processes_capturing_concurrently_keep_every_entry`] when it
/// re-executes this test binary as a writer child: `<store path>|<prefix>`.
const CHILD_WRITER_ENV: &str = "CAPSEM_TEST_DURABLE_STORE_CHILD";
const CHILD_WRITER_ENTRIES: usize = 300;

/// The child half of the cross-process test. A no-op unless spawned with
/// [`CHILD_WRITER_ENV`], so the normal test run only registers it.
#[test]
fn durable_store_child_writer() {
    let Ok(spec) = std::env::var(CHILD_WRITER_ENV) else {
        return;
    };
    let (path, prefix) = spec.split_once('|').expect("child spec is `<path>|<prefix>`");
    for index in 0..CHILD_WRITER_ENTRIES {
        disk_store_write(
            Path::new(path),
            CredentialProvider::OpenAi,
            &format!("{prefix}-{index}"),
            &format!("secret-{prefix}-{index}"),
        )
        .unwrap();
    }
}

fn spawn_child_writer(store: &Path, prefix: &str) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "durable::tests::durable_store_child_writer", "--nocapture"])
        .env(CHILD_WRITER_ENV, format!("{}|{prefix}", store.display()))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn child writer")
}

/// Two `capsem-process` instances share one credential store. Each capture is
/// load -> insert -> write-temp -> rename; a process-local mutex orders that
/// inside one process only, so two processes interleave and the second
/// rename silently drops everything the first one added (an auditor's
/// simulation kept 318 of 600). The store must be locked across processes.
#[test]
fn two_processes_capturing_concurrently_keep_every_entry() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("credential-store.json");
    let mut children = vec![spawn_child_writer(&store, "a"), spawn_child_writer(&store, "b")];
    for child in &mut children {
        let output = child.wait_with_output_ref();
        assert!(output.0.success(), "child writer failed: {}", output.1);
    }

    let map = disk_store_load(&store).unwrap();
    let mut missing = Vec::new();
    for prefix in ["a", "b"] {
        for index in 0..CHILD_WRITER_ENTRIES {
            let account = credential_store_account(CredentialProvider::OpenAi, &format!("{prefix}-{index}"));
            if map.get(&account).map(Secret::expose) != Some(&format!("secret-{prefix}-{index}")) {
                missing.push(account);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "{} of {} captures lost across processes; first missing: {:?}",
        missing.len(),
        2 * CHILD_WRITER_ENTRIES,
        missing.first()
    );
    let leftovers: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.contains(".tmp."))
        .collect();
    assert!(leftovers.is_empty(), "no temp files may survive: {leftovers:?}");
}

trait WaitOutputRef {
    fn wait_with_output_ref(&mut self) -> (std::process::ExitStatus, String);
}

impl WaitOutputRef for std::process::Child {
    fn wait_with_output_ref(&mut self) -> (std::process::ExitStatus, String) {
        use std::io::Read;
        let mut stderr = String::new();
        if let Some(mut pipe) = self.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        (self.wait().unwrap(), stderr)
    }
}

#[cfg(unix)]
#[test]
fn store_lock_file_is_owner_only_and_never_the_store_itself() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("nested").join("credential-store.json");
    disk_store_write(&store, CredentialProvider::Github, "ref-1", "secret-1").unwrap();
    let lock = store.parent().unwrap().join(".credential-store.json.lock");
    assert!(
        lock.exists(),
        "the lock is a sibling file that survives the store's rename"
    );
    assert_eq!(mode_of(&lock), 0o600);
    assert_eq!(mode_of(&store), 0o600);
    assert_eq!(
        disk_store_read(&store, CredentialProvider::Github, "ref-1")
            .unwrap()
            .expose(),
        "secret-1"
    );
}

#[test]
fn durable_store_refuses_new_entries_after_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credential-store.json");
    let mut entries = HashMap::new();
    for index in 0..MAX_CAPTURED_CREDENTIALS {
        entries.insert(format!("openai:ref-{index}"), "secret".to_string());
    }
    write_secret_file(&path, serde_json::to_string(&entries).unwrap().as_bytes()).unwrap();
    assert!(disk_store_write(&path, CredentialProvider::OpenAi, "new-ref", "new-secret").is_err());
    assert_eq!(disk_store_load(&path).unwrap().len(), MAX_CAPTURED_CREDENTIALS);
    disk_store_write(&path, CredentialProvider::OpenAi, "ref-0", "secret").unwrap();
}

#[test]
fn durable_store_refuses_oversized_secret() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credential-store.json");
    assert!(disk_store_write(
        &path,
        CredentialProvider::OpenAi,
        "new-ref",
        &"x".repeat(MAX_CREDENTIAL_BYTES + 1)
    )
    .is_err());
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn disk_store_load_rejects_symlinks_hardlinks_fifos_writable_and_oversized_files() {
    let dir = tempfile::tempdir().unwrap();

    // Missing file returns an empty map without error.
    assert!(disk_store_load(&dir.path().join("missing.json")).unwrap().is_empty());

    // Symlink to an existing JSON file must be refused rather than followed.
    let target = dir.path().join("target.json");
    write_secret_file(&target, b"{}").unwrap();
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(disk_store_load(&link).is_err(), "symlink store must be rejected");

    // Dangling symlink must be refused rather than silently treated as empty.
    let dangling = dir.path().join("dangling.json");
    std::os::unix::fs::symlink(dir.path().join("does-not-exist.json"), &dangling).unwrap();
    assert!(
        disk_store_load(&dangling).is_err(),
        "dangling symlink store must be rejected"
    );

    // Hard link (nlink > 1) must be refused.
    let hard = dir.path().join("hard.json");
    std::fs::hard_link(&target, &hard).unwrap();
    assert!(disk_store_load(&hard).is_err(), "hard-linked store must be rejected");

    // FIFO must be refused immediately without blocking.
    let fifo = dir.path().join("store.fifo");
    assert!(std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    assert!(disk_store_load(&fifo).is_err(), "FIFO store must be rejected");

    // Group-writable or world-writable file must be refused.
    let writable = dir.path().join("writable.json");
    write_secret_file(&writable, b"{}").unwrap();
    std::fs::set_permissions(&writable, std::fs::Permissions::from_mode(0o660)).unwrap();
    assert!(
        disk_store_load(&writable).is_err(),
        "group-writable store must be rejected"
    );

    // Current-user 0644 file (no external write) remains readable for compatibility.
    let mode_644 = dir.path().join("mode644.json");
    write_secret_file(&mode_644, b"{}").unwrap();
    std::fs::set_permissions(&mode_644, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(disk_store_load(&mode_644).unwrap().is_empty());

    // Store at exactly MAX_STORE_BYTES is accepted; MAX_STORE_BYTES + 1 is refused.
    let exact = dir.path().join("exact.json");
    write_secret_file(&exact, &vec![b' '; MAX_STORE_BYTES]).unwrap();
    assert!(disk_store_load(&exact).unwrap().is_empty());

    let oversized = dir.path().join("oversized.json");
    write_secret_file(&oversized, &vec![b' '; MAX_STORE_BYTES + 1]).unwrap();
    let err = disk_store_load(&oversized).unwrap_err();
    assert!(err.contains("size limit"), "unexpected oversized error: {err}");

    // Unicode whitespace and vertical tab/form feed remain treated as an empty store.
    let whitespace = dir.path().join("whitespace.json");
    write_secret_file(&whitespace, "\u{00a0}\x0b\x0c\n\t ".as_bytes()).unwrap();
    assert!(disk_store_load(&whitespace).unwrap().is_empty());
}

#[test]
fn disk_store_write_refuses_serialized_store_exceeding_size_limit_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credential-store.json");
    let escaped_value = "\x01".repeat(MAX_CREDENTIAL_BYTES);
    let mut entries = HashMap::new();
    for index in 0..341 {
        entries.insert(format!("openai:ref-{index:03}"), escaped_value.as_str());
    }
    let initial = serde_json::to_vec(&entries).unwrap();
    assert!(initial.len() <= MAX_STORE_BYTES);
    write_secret_file(&path, &initial).unwrap();

    let err = disk_store_write(&path, CredentialProvider::OpenAi, "ref-overflow", &escaped_value).unwrap_err();
    assert!(err.contains("size limit"), "unexpected write overflow error: {err}");
    assert_eq!(std::fs::read(&path).unwrap(), initial);
    let leftovers: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.contains(".tmp."))
        .collect();
    assert!(leftovers.is_empty(), "no temp files may survive: {leftovers:?}");
}
