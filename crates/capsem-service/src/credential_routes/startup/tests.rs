use super::*;
use crate::tests::{EnvVarGuard, SETTINGS_ENV_LOCK};

#[tokio::test]
async fn startup_does_not_capture_host_environment_credentials() {
    let _lock = SETTINGS_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _store = EnvVarGuard::set("CAPSEM_CREDENTIAL_STORE_PATH", dir.path().join("store.json"));
    let _file = EnvVarGuard::set(INPUT_FILE_ENV, "");
    let _selection = EnvVarGuard::set("CAPSEM_CREDENTIAL_INJECTION_ENV", "OPENAI_API_KEY");
    let _key = EnvVarGuard::set("OPENAI_API_KEY", "private-unselected-key");
    CredentialStore::global().clear_for_test();
    assert_eq!(import_host_inputs().unwrap(), 0);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    CredentialStore::global().clear_for_test();
}

#[tokio::test]
async fn startup_reloads_explicit_private_bindings_without_new_references() {
    let _lock = SETTINGS_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.json");
    let store_path = dir.path().join("store.json");
    let _store = EnvVarGuard::set("CAPSEM_CREDENTIAL_STORE_PATH", &store_path);
    let _source = EnvVarGuard::set(INPUT_FILE_ENV, &input);
    CredentialStore::global().clear_for_test();
    capsem_foundation::unix::fs::atomic_write_private(
        &input,
        br#"{"credentials":[
            {"binding":{"origin":"https://tickets.example","placement":{"kind":"header","name":"authorization"}},"value":"private-file-fixture"},
            {"binding":{"origin":"https://reports.example:8443","placement":{"kind":"query","name":"key"}},"value":"private-memory-fixture","storage":"memory"}
        ]}"#,
    )
    .unwrap();
    assert_eq!(import_host_inputs().unwrap(), 2);
    let durable = store_path.with_extension("http.json");
    let persisted = std::fs::read(&durable).unwrap();
    let text = std::str::from_utf8(&persisted).unwrap();
    assert!(text.contains("private-file-fixture"));
    assert!(!text.contains("private-memory-fixture"));
    assert_eq!(import_host_inputs().unwrap(), 2);
    assert_eq!(std::fs::read(&durable).unwrap(), persisted);
    assert!(!store_path.exists());
    capsem_foundation::unix::fs::atomic_write_private(&input, b"private-invalid-input").unwrap();
    assert_eq!(import_host_inputs().unwrap_err(), "invalid credential input file");
    CredentialStore::global().clear_for_test();
}
