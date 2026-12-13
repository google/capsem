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
    assert!(!CredentialStore::default().replay_available_in_memory(CredentialProvider::OpenAi, &reference));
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
    assert_eq!(store.cache_get(CredentialProvider::OpenAi, "new-ref").unwrap(), None);
    assert!(!store.capture(CredentialProvider::OpenAi, "ref-0", "existing").unwrap());
}
