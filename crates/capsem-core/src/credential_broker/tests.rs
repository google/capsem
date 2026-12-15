use super::*;

#[test]
fn basic_auth_uses_the_reference_as_a_scoped_password() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use capsem_credentials::{CredentialPersistence, HttpCredentialBinding};

    let store = CredentialStore::default();
    let binding = HttpCredentialBinding::new(
        "https://repo.example",
        HttpCredentialPlacement::Header("authorization".into()),
    )
    .unwrap();
    let metadata = store
        .register_http(binding, "fixture-token", CredentialPersistence::Memory)
        .unwrap();
    let approved = [metadata.id];
    let reference = store.http_reference(metadata.id, &approved).unwrap().unwrap();
    let original = format!("Basic {}", STANDARD.encode(format!("ci:{reference}")));
    let mut headers = http::HeaderMap::new();
    headers.insert(http::header::AUTHORIZATION, original.parse().unwrap());
    assert!(has_brokered_http_references(&headers, None));
    let origin = reqwest::Url::parse("https://repo.example/work").unwrap();
    let authority = HttpCredentialAuthority {
        store: &store,
        origin: &origin,
        approved: &approved,
    };
    let mut substituted = headers.clone();
    let result = substitute_scoped_upstream_credentials(&mut substituted, None, Some(&authority)).unwrap();
    assert_eq!(result.credential_ref.as_deref(), Some(reference.as_str()));
    assert_eq!(
        substituted[http::header::AUTHORIZATION],
        format!("Basic {}", STANDARD.encode("ci:fixture-token"))
    );
    let wrong = reqwest::Url::parse("https://repo.example:8443/work").unwrap();
    let unrelated = HttpCredentialAuthority {
        origin: &wrong,
        ..authority
    };
    assert!(substitute_scoped_upstream_credentials(&mut headers, None, Some(&unrelated)).is_err());
    assert_eq!(headers[http::header::AUTHORIZATION], original);
}

#[test]
fn unlisted_https_destination_uses_only_its_approved_binding() {
    use capsem_credentials::{CredentialPersistence, HttpCredentialBinding, HttpCredentialPlacement};

    let store = CredentialStore::default();
    let binding = HttpCredentialBinding::new(
        "https://tickets.example",
        HttpCredentialPlacement::Header("authorization".into()),
    )
    .unwrap();
    let record = store
        .register_http(binding, "fixture-value", CredentialPersistence::Memory)
        .unwrap();
    let approved = [record.id];
    let reference = store.http_reference(record.id, &approved).unwrap().unwrap();
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::AUTHORIZATION,
        format!("Bearer {reference}").parse().unwrap(),
    );
    let original = headers.clone();
    let origin = reqwest::Url::parse("https://tickets.example").unwrap();
    let authority = HttpCredentialAuthority {
        store: &store,
        origin: &origin,
        approved: &approved,
    };
    let result = substitute_scoped_upstream_credentials(&mut headers, None, Some(&authority)).unwrap();
    assert_eq!(headers[http::header::AUTHORIZATION], "Bearer fixture-value");
    assert_eq!(result.credential_ref.as_deref(), Some(reference.as_str()));

    let unrelated_origin = reqwest::Url::parse("https://other.example").unwrap();
    let unrelated = HttpCredentialAuthority {
        origin: &unrelated_origin,
        ..authority
    };
    let mut headers = original.clone();
    assert!(substitute_scoped_upstream_credentials(&mut headers, None, Some(&unrelated)).is_err());
    assert_eq!(headers, original);
}

mod host_binding;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

struct EnvGuard {
    // Redirects CAPSEM_HOME/RUN_DIR/ASSETS_DIR together; restores on drop.
    _capsem_paths: capsem_foundation::paths::CapsemPathsGuard,
    old_home: Option<String>,
    old_store: Option<String>,
    // Last field: released only after Drop has restored the environment.
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

impl EnvGuard {
    fn install(
        lock: tokio::sync::MutexGuard<'static, ()>,
        capsem_home: &std::path::Path,
        home: &std::path::Path,
        test_store: &std::path::Path,
    ) -> Self {
        CredentialStore::global().clear_for_test();
        let old_home = std::env::var("HOME").ok();
        let old_store = std::env::var(STORE_PATH_ENV).ok();
        std::env::set_var("HOME", home);
        std::env::set_var(STORE_PATH_ENV, test_store);
        Self {
            _capsem_paths: capsem_foundation::paths::CapsemPathsGuard::redirect(capsem_home),
            old_home,
            old_store,
            _lock: lock,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        CredentialStore::global().clear_for_test();
        match &self.old_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
        match &self.old_store {
            Some(v) => std::env::set_var(STORE_PATH_ENV, v),
            None => std::env::remove_var(STORE_PATH_ENV),
        }
    }
}

#[test]
fn credential_store_uses_disk_backend_by_default() {
    let _lock = TEST_ENV_LOCK.blocking_lock();
    let dir = tempfile::tempdir().unwrap();
    let old_store = std::env::var(STORE_PATH_ENV).ok();
    let _capsem_paths = capsem_foundation::paths::CapsemPathsGuard::redirect(&dir.path().join("capsem-home"));
    std::env::remove_var(STORE_PATH_ENV);
    CredentialStore::global().clear_for_test();

    assert_eq!(
        credential_store_status().backend,
        "disk",
        "default credential storage must not touch the native macOS Keychain"
    );

    CredentialStore::global().clear_for_test();
    match old_store {
        Some(v) => std::env::set_var(STORE_PATH_ENV, v),
        None => std::env::remove_var(STORE_PATH_ENV),
    }
}

#[test]
fn default_credential_store_writes_capsem_home_disk_file() {
    let _lock = TEST_ENV_LOCK.blocking_lock();
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let old_store = std::env::var(STORE_PATH_ENV).ok();
    let _capsem_paths = capsem_foundation::paths::CapsemPathsGuard::redirect(&capsem_home);
    std::env::remove_var(STORE_PATH_ENV);
    CredentialStore::global().clear_for_test();

    let observation = CredentialObservation {
        provider: CredentialProvider::Google,
        raw_value: "ya29.release-disk-store".to_string(),
        source: "http.body.response.$.refresh_token".to_string(),
        event_type: Some("http.response".to_string()),
        trace_id: Some("trace-release-store".to_string()),
        context_json: None,
    };
    let brokered = broker_observed_credential(&observation).unwrap();
    let store_path = capsem_home.join("credentials").join("credential-store.json");
    let stored: std::collections::HashMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(&store_path).unwrap()).unwrap();

    assert_eq!(credential_store_status().backend, "disk");
    assert_eq!(
        stored.get(&credential_store_account(
            CredentialProvider::Google,
            &brokered.credential_ref
        )),
        Some(&"ya29.release-disk-store".to_string()),
        "release credential storage must use the file-backed CAPSEM_HOME store"
    );
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(&store_path).unwrap().permissions().mode() & 0o777,
        0o600,
        "the public broker path must persist plaintext credentials owner-only"
    );
    let mut siblings: Vec<String> = std::fs::read_dir(store_path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    siblings.sort();
    assert_eq!(
        siblings,
        [".credential-store.json.lock", "credential-store.json"],
        "the public broker path must retain its cross-process lock but no temporary siblings"
    );

    CredentialStore::global().clear_for_test();
    match old_store {
        Some(v) => std::env::set_var(STORE_PATH_ENV, v),
        None => std::env::remove_var(STORE_PATH_ENV),
    }
}

#[test]
fn http_detector_detects_github_authorization_without_raw_leak() {
    let obs = detect_http_credential("api.github.com", "authorization", b"Bearer github_pat_secret")
        .expect("github token should be detected");
    assert_eq!(obs.provider, CredentialProvider::Github);
    let event = obs.redacted_event("captured");
    assert!(is_broker_reference(&event.substitution_ref));
    assert!(!event.substitution_ref.contains("github_pat_secret"));
    assert!(!event.context_json.unwrap().contains("github_pat_secret"));
}

#[test]
fn http_detector_detects_google_api_key_header_on_google_host() {
    let obs = detect_http_credential(
        "generativelanguage.googleapis.com",
        "x-goog-api-key",
        b"capsem_test_google_stream_key_0123456789abcdef",
    )
    .expect("Google API key header should be detected for a Google destination");

    assert_eq!(obs.provider, CredentialProvider::Google);
    assert_eq!(obs.raw_value, "capsem_test_google_stream_key_0123456789abcdef");
    assert_eq!(obs.source, "http.header.x-goog-api-key");
    let event = obs.redacted_event("captured");
    assert!(is_broker_reference(&event.substitution_ref));
    assert!(!event.context_json.unwrap().contains("capsem_test_google_stream_key"));
}

#[test]
fn http_detector_refuses_unknown_openai_compatible_authorization() {
    let obs = detect_http_credential_with_provider(
        "127.0.0.1",
        Some(ProviderKind::Unknown),
        "authorization",
        b"Bearer capsem_test_sdk_api_key_repeat_0123456789abcdef",
    );
    assert!(
        obs.is_none(),
        "unknown destinations must not capture opaque credentials"
    );
}

#[test]
fn http_detector_refuses_unknown_anthropic_compatible_api_key() {
    let obs = detect_http_credential_with_provider(
        "127.0.0.1",
        Some(ProviderKind::Unknown),
        "x-api-key",
        b"capsem_test_anthropic_stream_key_0123456789abcdef",
    );
    assert!(
        obs.is_none(),
        "unknown destinations must not capture opaque credentials"
    );
}

#[test]
fn http_body_detector_finds_github_token_exchange_and_redacts_body() {
    let body = br#"{"access_token":"github_pat_body_secret","token_type":"bearer"}"#;
    let found = detect_http_body_credentials("api.github.com", "/login/oauth/access_token", "response", body);

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].provider, CredentialProvider::Github);
    assert_eq!(found[0].raw_value, "github_pat_body_secret");
    let redacted = redact_observed_credentials_in_bytes(body, &found);
    let redacted = String::from_utf8(redacted).unwrap();
    assert!(redacted.contains("credential:blake3:"));
    assert!(!redacted.contains("github_pat_body_secret"));
}

#[test]
fn http_body_detector_finds_google_oauth_json_response_without_token_prefix() {
    let body =
        br#"{"access_token":"ya29.live-access-token","refresh_token":"1//live-refresh-token","expires_in":3599}"#;
    let found = detect_http_body_credentials("oauth2.googleapis.com", "/token", "response", body);

    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|obs| obs.provider == CredentialProvider::Google));
    assert!(found
        .iter()
        .any(|obs| obs.source == "http.body.response.$.access_token"));
    assert!(found
        .iter()
        .any(|obs| obs.source == "http.body.response.$.refresh_token"));

    let redacted = String::from_utf8(redact_observed_credentials_in_bytes(body, &found)).unwrap();
    assert!(redacted.contains("credential:blake3:"));
    assert!(!redacted.contains("ya29.live-access-token"));
    assert!(!redacted.contains("1//live-refresh-token"));
}

#[test]
fn http_body_detector_finds_google_oauth_form_request() {
    let body = b"grant_type=authorization_code&code=4%2F0AfJohXsecret&client_id=public-client";
    let found = detect_http_body_credentials("oauth2.googleapis.com", "/token", "request", body);

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].provider, CredentialProvider::Google);
    assert_eq!(found[0].raw_value, "4/0AfJohXsecret");
    assert_eq!(found[0].source, "http.body.request.form.code");

    let redacted = String::from_utf8(redact_observed_credentials_in_bytes(body, &found)).unwrap();
    assert!(redacted.contains("credential:blake3:"));
    assert!(!redacted.contains("4/0AfJohXsecret"));
}

#[test]
fn http_body_detector_finds_local_oauth_fixture_response() {
    let body = br#"{"access_token":"capsem_test_oauth_access_0123456789abcdef","refresh_token":"capsem_test_oauth_refresh_0123456789abcdef"}"#;
    let found = detect_http_body_credentials("127.0.0.1", "/oauth/token", "response", body);

    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|obs| obs.provider == CredentialProvider::Google));
    assert!(found
        .iter()
        .any(|obs| obs.source == "http.body.response.$.access_token"));
    assert!(found
        .iter()
        .any(|obs| obs.source == "http.body.response.$.refresh_token"));

    let redacted = String::from_utf8(redact_observed_credentials_in_bytes(body, &found)).unwrap();
    assert!(redacted.contains("credential:blake3:"));
    assert!(!redacted.contains("capsem_test_oauth_access_0123456789abcdef"));
    assert!(!redacted.contains("capsem_test_oauth_refresh_0123456789abcdef"));
}

#[test]
fn http_body_detector_finds_local_nested_credential_response() {
    let body = br#"{"oauth":{"access_token":"capsem_test_oauth_access_0123456789abcdef","refresh_token":"capsem_test_oauth_refresh_0123456789abcdef","id_token":"capsem_test_oauth_id_0123456789abcdef"}}"#;
    let found = detect_http_body_credentials("127.0.0.1", "/credential/response", "response", body);

    assert_eq!(found.len(), 3);
    assert!(found
        .iter()
        .filter(|obs| obs.provider == CredentialProvider::Google)
        .all(|obs| matches!(
            obs.source.as_str(),
            "http.body.response.$.oauth.access_token"
                | "http.body.response.$.oauth.refresh_token"
                | "http.body.response.$.oauth.id_token"
        )));

    let redacted = String::from_utf8(redact_observed_credentials_in_bytes(body, &found)).unwrap();
    assert!(redacted.contains("credential:blake3:"));
    assert!(!redacted.contains("capsem_test_oauth_access_0123456789abcdef"));
    assert!(!redacted.contains("capsem_test_oauth_refresh_0123456789abcdef"));
    assert!(!redacted.contains("capsem_test_oauth_id_0123456789abcdef"));
}

#[test]
fn http_body_credential_candidate_is_limited_to_known_exchange_paths() {
    assert!(is_http_body_credential_candidate("oauth2.googleapis.com", "/token"));
    assert!(is_http_body_credential_candidate(
        "api.github.com",
        "/login/oauth/access_token"
    ));
    assert!(!is_http_body_credential_candidate(
        "daily-cloudcode-pa.googleapis.com",
        "/v1internal:streamGenerateContent"
    ));
    assert!(is_http_body_credential_candidate("127.0.0.1", "/oauth/token"));
    assert!(is_http_body_credential_candidate("localhost", "/oauth/token"));
    assert!(is_http_body_credential_candidate("127.0.0.1", "/credential/response"));
    assert!(!is_http_body_credential_candidate("example.com", "/token"));
}

#[test]
fn substitution_is_domain_separated_by_provider() {
    let raw = "shared-token";
    let github = substitute_credential_value(CredentialProvider::Github, raw);
    let openai = substitute_credential_value(CredentialProvider::OpenAi, raw);
    assert_ne!(github, openai);
    assert!(is_broker_reference(&github));
    assert!(is_broker_reference(&openai));
}

#[test]
fn brokered_reference_does_not_leak_secret_to_unbound_domain() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    // Seed a real Anthropic secret and get its opaque broker reference.
    let obs = CredentialObservation {
        provider: CredentialProvider::Anthropic,
        raw_value: "sk-ant-secret-do-not-leak".to_string(),
        source: "http.header.authorization".to_string(),
        event_type: Some("http.request".to_string()),
        trace_id: None,
        context_json: None,
    };
    let brokered = broker_observed_credential(&obs).unwrap();
    let reference = brokered.credential_ref;

    // A guest sends the Anthropic reference to an unrelated destination. The
    // destination binds to no provider, so the host must NOT dereference the
    // reference back to the raw Anthropic secret.
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::AUTHORIZATION,
        http::HeaderValue::from_str(&format!("Bearer {reference}")).unwrap(),
    );
    let result = substitute_brokered_upstream_credentials("evil.example.com", None, &mut headers, None);

    assert!(
        result.is_err(),
        "reference with no provider binding for the destination must not be dereferenced"
    );
    let auth = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        !auth.contains("sk-ant-secret-do-not-leak"),
        "raw secret must never be materialized into a request to an unbound domain"
    );
}

#[test]
fn ollama_destination_cannot_redeem_openai_reference() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    let obs = CredentialObservation {
        provider: CredentialProvider::OpenAi,
        raw_value: "sk-openai-secret-do-not-leak".to_string(),
        source: "http.header.authorization".to_string(),
        event_type: Some("http.request".to_string()),
        trace_id: None,
        context_json: None,
    };
    let reference = broker_observed_credential(&obs).unwrap().credential_ref;
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::AUTHORIZATION,
        http::HeaderValue::from_str(&format!("Bearer {reference}")).unwrap(),
    );

    let result = substitute_brokered_upstream_credentials("127.0.0.1", Some(ProviderKind::Ollama), &mut headers, None);
    assert!(
        result.is_err(),
        "an Ollama endpoint must not redeem an OpenAI reference"
    );
    let auth = headers.get(http::header::AUTHORIZATION).unwrap().to_str().unwrap();
    assert!(!auth.contains("sk-openai-secret-do-not-leak"));

    substitute_brokered_upstream_credentials("api.openai.com", Some(ProviderKind::OpenAi), &mut headers, None).unwrap();
    let auth = headers.get(http::header::AUTHORIZATION).unwrap().to_str().unwrap();
    assert_eq!(auth, "Bearer sk-openai-secret-do-not-leak");
}

#[test]
fn brokered_reference_substitutes_for_matching_provider_domain() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    let obs = CredentialObservation {
        provider: CredentialProvider::Anthropic,
        raw_value: "sk-ant-legit-value".to_string(),
        source: "http.header.authorization".to_string(),
        event_type: Some("http.request".to_string()),
        trace_id: None,
        context_json: None,
    };
    let brokered = broker_observed_credential(&obs).unwrap();
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::AUTHORIZATION,
        http::HeaderValue::from_str(&format!("Bearer {}", brokered.credential_ref)).unwrap(),
    );
    // The Anthropic reference sent to an Anthropic domain resolves to the secret.
    substitute_brokered_upstream_credentials("api.anthropic.com", None, &mut headers, None).unwrap();
    let auth = headers.get(http::header::AUTHORIZATION).unwrap().to_str().unwrap();
    assert_eq!(auth, "Bearer sk-ant-legit-value");
}

#[test]
fn brokered_reference_is_refused_outside_the_providers_credential_slots() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    let brokered = broker_observed_credential(&CredentialObservation {
        provider: CredentialProvider::Github,
        raw_value: "github_pat_reflection_secret".to_string(),
        source: "http.header.authorization".to_string(),
        event_type: Some("http.request".to_string()),
        trace_id: None,
        context_json: None,
    })
    .unwrap();
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::AUTHORIZATION,
        http::HeaderValue::from_str(&format!("Bearer {}", brokered.credential_ref)).unwrap(),
    );
    headers.insert(
        "x-probe",
        http::HeaderValue::from_str(&brokered.credential_ref).unwrap(),
    );
    let header_error = substitute_brokered_upstream_credentials("uploads.github.com", None, &mut headers, None)
        .expect_err("a provider binding must not authorize arbitrary header fields");
    assert!(header_error.contains("credential slot"), "{header_error}");
    assert_eq!(headers["x-probe"], brokered.credential_ref);
    assert_eq!(
        headers[http::header::AUTHORIZATION],
        format!("Bearer {}", brokered.credential_ref)
    );
    assert!(!headers["x-probe"].to_str().unwrap().contains("reflection_secret"));

    let mut headers = http::HeaderMap::new();
    let query = format!("name={}", brokered.credential_ref);
    let query_error = substitute_brokered_upstream_credentials("uploads.github.com", None, &mut headers, Some(&query))
        .expect_err("a provider binding must not authorize arbitrary query fields");
    assert!(query_error.contains("credential slot"), "{query_error}");
    assert!(headers.is_empty());

    let mut headers = http::HeaderMap::new();
    let query = format!("access_token={}", brokered.credential_ref);
    let materialized =
        substitute_brokered_upstream_credentials("api.github.com", None, &mut headers, Some(&query)).unwrap();
    assert_eq!(
        materialized.query.as_deref(),
        Some("access_token=github_pat_reflection_secret"),
        "the approved GitHub credential query slot remains supported"
    );
}

#[test]
fn broker_stores_secret_without_writing_user_settings() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    let obs = CredentialObservation {
        provider: CredentialProvider::Github,
        raw_value: "github_pat_store_me".to_string(),
        source: "http.header.authorization".to_string(),
        event_type: Some("http.request".to_string()),
        trace_id: Some("trace-test".to_string()),
        context_json: None,
    };

    let brokered = broker_observed_credential(&obs).unwrap();
    assert!(is_broker_reference(&brokered.credential_ref));
    assert_eq!(
        brokered.store_account,
        credential_store_account(CredentialProvider::Github, &brokered.credential_ref)
    );

    assert!(
        !capsem_home.join("settings.toml").exists(),
        "credential broker must not create settings files for credential refs"
    );

    assert_eq!(
        resolve_broker_reference_for_provider(CredentialProvider::Github, &brokered.credential_ref)
            .unwrap()
            .as_deref(),
        Some("github_pat_store_me")
    );
    assert!(!brokered.credential_ref.contains("github_pat_store_me"));
}

#[test]
fn duplicate_capture_is_memory_fast_and_does_not_rewrite_durable_store() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    let obs = CredentialObservation {
        provider: CredentialProvider::OpenAi,
        raw_value: "sk-capsem_test_duplicate_capture_0123456789abcdef".to_string(),
        source: "http.body.response.$.api_key".to_string(),
        event_type: Some("http.response".to_string()),
        trace_id: Some("trace-duplicate-capture".to_string()),
        context_json: None,
    };

    let first = broker_observed_credential(&obs).unwrap();
    let mut perms = std::fs::metadata(&test_store).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&test_store, perms).unwrap();

    let second = broker_observed_credential(&obs).expect("duplicate capture must use memory cache, not rewrite disk");
    assert_eq!(second.credential_ref, first.credential_ref);
    assert!(first.newly_captured);
    assert!(!second.newly_captured);
    assert_eq!(credential_store_status().cached_count, 1);

    let mut perms = std::fs::metadata(&test_store).unwrap().permissions();
    perms.set_mode(0o600);
    std::fs::set_permissions(&test_store, perms).unwrap();
}

#[test]
fn replay_status_is_memory_only_and_hydration_is_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    let empty_status = credential_store_status();
    assert_eq!(empty_status.backend, "disk_override");
    assert!(empty_status.ready);
    assert_eq!(empty_status.cached_count, 0);

    let obs = CredentialObservation {
        provider: CredentialProvider::Google,
        raw_value: "ya29.memory-first".to_string(),
        source: "http.body.response.$.refresh_token".to_string(),
        event_type: Some("http.response".to_string()),
        trace_id: Some("trace-hydrate".to_string()),
        context_json: None,
    };
    let brokered = broker_observed_credential(&obs).unwrap();
    assert!(broker_reference_replay_available(
        Some("google"),
        &brokered.credential_ref
    ));

    CredentialStore::global().clear_for_test();
    assert!(
        !broker_reference_replay_available(Some("google"), &brokered.credential_ref),
        "status checks must not read durable credential storage"
    );
    assert_eq!(
        credential_store_status().cached_count,
        0,
        "credential-store status must be memory-only"
    );

    assert_eq!(hydrate_credential_runtime_cache_from_durable_store().unwrap(), 1);
    let hydrated = credential_store_status();
    assert!(hydrated.ready);
    assert_eq!(hydrated.status, "ready");
    assert_eq!(hydrated.cached_count, 1);
    assert_eq!(hydrated.last_hydrated_count, 1);
    assert!(hydrated.last_hydrated_unix_ms.is_some());
    assert!(broker_reference_replay_available(
        Some("google"),
        &brokered.credential_ref
    ));
}

#[test]
fn substitution_resolution_rehydrates_runtime_cache_on_real_use() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    let obs = CredentialObservation {
        provider: CredentialProvider::OpenAi,
        raw_value: "sk-openai-runtime-miss".to_string(),
        source: "http.header.authorization".to_string(),
        event_type: Some("http.request".to_string()),
        trace_id: Some("trace-rehydrate".to_string()),
        context_json: None,
    };
    let brokered = broker_observed_credential(&obs).unwrap();
    CredentialStore::global().clear_for_test();

    assert_eq!(
        resolve_broker_reference_for_provider(CredentialProvider::OpenAi, &brokered.credential_ref)
            .unwrap()
            .as_deref(),
        Some("sk-openai-runtime-miss")
    );
    assert!(
        broker_reference_replay_available(Some("openai"), &brokered.credential_ref),
        "real substitution use should populate the runtime cache"
    );
}

#[test]
fn broker_test_store_preserves_concurrent_captures() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    let observations: Vec<_> = (0..64)
        .map(|index| CredentialObservation {
            provider: if index % 2 == 0 {
                CredentialProvider::OpenAi
            } else {
                CredentialProvider::Google
            },
            raw_value: format!("capsem_concurrent_secret_{index:02}"),
            source: "http.header.authorization".to_string(),
            event_type: Some("http.request".to_string()),
            trace_id: Some("trace-concurrent".to_string()),
            context_json: None,
        })
        .collect();

    std::thread::scope(|scope| {
        for observation in &observations {
            scope.spawn(move || {
                broker_observed_credential(observation).unwrap();
            });
        }
    });

    for observation in &observations {
        let credential_ref = observation.credential_ref();
        assert_eq!(
            resolve_broker_reference_for_provider(observation.provider, &credential_ref)
                .unwrap()
                .as_deref(),
            Some(observation.raw_value.as_str()),
            "missing brokered credential ref {credential_ref}"
        );
    }
}

#[test]
fn replay_availability_requires_resolvable_broker_secret() {
    let dir = tempfile::tempdir().unwrap();
    let capsem_home = dir.path().join("capsem-home");
    let test_store = dir.path().join("credential-store.json");
    let _guard = EnvGuard::install(TEST_ENV_LOCK.blocking_lock(), &capsem_home, dir.path(), &test_store);

    let missing = credential_reference("google", "not-stored");
    assert!(!broker_reference_replay_available(Some("google"), &missing));

    let brokered = broker_observed_credential(&CredentialObservation {
        provider: CredentialProvider::Google,
        raw_value: "ya29.refresh-token".to_string(),
        source: "http.body.response.$.refresh_token".to_string(),
        event_type: Some("http.response".to_string()),
        trace_id: Some("trace-oauth".to_string()),
        context_json: None,
    })
    .unwrap();
    assert!(broker_reference_replay_available(
        Some("google"),
        &brokered.credential_ref
    ));
    assert!(broker_reference_replay_available(None, &brokered.credential_ref));
    assert!(!broker_reference_replay_available(
        Some("openai"),
        &brokered.credential_ref
    ));
}

#[test]
fn credential_provider_detection_is_case_insensitive() {
    // Domains are case-insensitive; a mixed-case host must still map to its
    // provider so credential capture/brokering is not silently skipped.
    assert_eq!(
        credential_provider_for_request("API.ANTHROPIC.COM", None),
        Some(CredentialProvider::Anthropic)
    );
    assert_eq!(
        credential_provider_for_request("Api.GitHub.Com", None),
        Some(CredentialProvider::Github)
    );
    assert_eq!(
        credential_provider_for_request("oauth2.GOOGLEAPIS.com", None),
        Some(CredentialProvider::Google)
    );
}

fn header_observation(raw_value: &str) -> CredentialObservation {
    CredentialObservation {
        provider: CredentialProvider::Anthropic,
        raw_value: raw_value.to_string(),
        source: "http.header.authorization".to_string(),
        event_type: None,
        trace_id: None,
        context_json: None,
    }
}

#[test]
fn a_placeholder_key_does_not_rewrite_the_words_it_spells() {
    // `ollama launch` sends the literal key `ollama`; a guest can send any
    // word it wants scrubbed. Neither is a secret, and rewriting every
    // occurrence would make the ledger misstate what left the VM.
    let body = "write the token to /root/claude-ollama-launch.txt with ollama";
    for placeholder in ["ollama", "EMPTY", "lm-studio", "sk-1234", "rm -rf /"] {
        let redacted = redact_observed_credentials_in_text(body, &[header_observation(placeholder)]);
        assert_eq!(redacted, body, "{placeholder} rewrote the body");
    }
}

#[test]
fn a_key_at_the_floor_is_still_redacted_everywhere() {
    let key = "k".repeat(MIN_REDACTED_CREDENTIAL_LEN);
    let short = "k".repeat(MIN_REDACTED_CREDENTIAL_LEN - 1);
    let body = format!("echo {key} and again {key}");
    let observation = header_observation(&key);

    let redacted = redact_observed_credentials_in_text(&body, std::slice::from_ref(&observation));
    assert!(!redacted.contains(&key));
    assert_eq!(redacted.matches(&observation.credential_ref()).count(), 2);
    assert_eq!(
        redact_observed_credentials_in_text(&short, &[header_observation(&short)]),
        short
    );
}
