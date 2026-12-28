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
            if map.get(&account).map(String::as_str) != Some(&format!("secret-{prefix}-{index}")) {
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
        disk_store_read(&store, CredentialProvider::Github, "ref-1").unwrap(),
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

/// The store of HTTP credentials already refused these; the provider store
/// followed links and read files that other users could change.
#[test]
fn a_store_file_that_is_not_ours_alone_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let body = br#"{"openai:ref":"planted"}"#;
    let store = |name: &str, mode: u32| {
        write_secret_file(&at(name), body).unwrap();
        std::fs::set_permissions(at(name), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    store("private.json", 0o600);
    assert_eq!(disk_store_load(&at("private.json")).unwrap()["openai:ref"], "planted");
    assert!(disk_store_load(&at("absent.json")).unwrap().is_empty());

    std::os::unix::fs::symlink(at("private.json"), at("link.json")).unwrap();
    std::os::unix::fs::symlink(at("absent.json"), at("dangling.json")).unwrap();
    store("writable.json", 0o622);
    store("readable.json", 0o644);
    store("twice.json", 0o600);
    std::fs::hard_link(at("twice.json"), at("second-name.json")).unwrap();
    write_secret_file(&at("huge.json"), &vec![b' '; MAX_STORE_BYTES as usize + 1]).unwrap();
    let loaded: Vec<_> = [
        "link.json",
        "dangling.json",
        "writable.json",
        "readable.json",
        "twice.json",
        "huge.json",
    ]
    .into_iter()
    .filter(|name| disk_store_load(&at(name)).is_ok())
    .collect();
    assert!(loaded.is_empty(), "loaded: {loaded:?}");
}
