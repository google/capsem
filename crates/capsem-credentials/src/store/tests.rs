use super::*;

#[test]
fn memory_injection_resolves_without_creating_disk_state_and_loses_on_restart() {
    let store = CredentialStore::default();
    let reference = store
        .inject(
            CredentialProvider::OpenAi,
            "injected-secret",
            CredentialPersistence::Memory,
        )
        .unwrap();
    assert_eq!(
        reference,
        capsem_proto::credential_reference::credential_reference("openai", "injected-secret")
    );
    assert_eq!(
        store
            .resolve(CredentialProvider::OpenAi, &reference)
            .unwrap()
            .as_deref(),
        Some("injected-secret")
    );
    assert_eq!(store.memory_credentials().unwrap().len(), 1);
    assert!(!format!("{:?}", store.memory_credentials().unwrap()).contains("injected-secret"));
    assert!(!CredentialStore::default().replay_available_in_memory(CredentialProvider::OpenAi, &reference));
}

#[test]
fn host_handoff_validates_entire_batch_before_mutating_memory() {
    let source = CredentialStore::default();
    let reference = source
        .inject(
            CredentialProvider::Github,
            "injected-secret",
            CredentialPersistence::Memory,
        )
        .unwrap();
    let target = CredentialStore::default();
    let mut entries = source.memory_credentials().unwrap();
    let mut invalid = entries[0].clone();
    invalid.provider = "openai".into();
    entries.push(invalid);
    assert!(target.import_memory_credentials(entries).is_err());
    assert_eq!(target.status().cached_count, 0);
    target
        .import_memory_credentials(source.memory_credentials().unwrap())
        .unwrap();
    assert_eq!(
        target
            .resolve(CredentialProvider::Github, &reference)
            .unwrap()
            .as_deref(),
        Some("injected-secret")
    );
    assert!(target.memory_credentials().unwrap().len() == 1);
}

#[test]
fn invalid_injection_is_redacted_and_does_not_enter_cache() {
    let store = CredentialStore::default();
    for secret in ["", "private\nsecret", "private\0secret"] {
        let error = store
            .inject(CredentialProvider::OpenAi, secret, CredentialPersistence::Memory)
            .unwrap_err();
        assert!(!error.contains("private"));
    }
    assert_eq!(store.status().cached_count, 0);
}

#[test]
fn capture_limit_refuses_new_secret_without_caching_it() {
    let store = CredentialStore::default();
    for index in 0..durable::MAX_CAPTURED_CREDENTIALS {
        store
            .cache_insert(CredentialProvider::OpenAi, &format!("ref-{index}"), "existing")
            .unwrap();
    }
    let error = store
        .capture(CredentialProvider::OpenAi, "new-ref", "new-secret")
        .unwrap_err();
    assert!(error.contains("full"));
    assert_eq!(store.status().cached_count, durable::MAX_CAPTURED_CREDENTIALS);
    assert!(store
        .cache_get(CredentialProvider::OpenAi, "new-ref")
        .unwrap()
        .is_none());
    assert!(!store.capture(CredentialProvider::OpenAi, "ref-0", "existing").unwrap());
}

#[test]
fn capture_treats_identical_value_as_idempotent_and_rejects_collision_without_leaking_secret() {
    let store = CredentialStore::default();
    store
        .cache_insert(CredentialProvider::OpenAi, "ref-collide", "first-secret-alpha")
        .unwrap();
    assert!(!store
        .capture(CredentialProvider::OpenAi, "ref-collide", "first-secret-alpha")
        .unwrap());
    let err = store
        .capture(CredentialProvider::OpenAi, "ref-collide", "second-secret-beta")
        .unwrap_err();
    assert!(err.contains("collision"));
    assert!(!err.contains("first-secret-alpha"));
    assert!(!err.contains("second-secret-beta"));
    assert_eq!(
        format!(
            "{:?}",
            store
                .cache_get(CredentialProvider::OpenAi, "ref-collide")
                .unwrap()
                .unwrap()
        ),
        "[REDACTED]"
    );
    assert!(store.replay_available_in_memory(CredentialProvider::OpenAi, "ref-collide"));
    assert!(!store.replay_available_in_memory(CredentialProvider::OpenAi, "ref-missing"));
}
