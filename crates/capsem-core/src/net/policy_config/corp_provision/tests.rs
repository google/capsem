use super::*;

#[test]
fn test_validate_valid_corp_toml() {
    let content = r#"
[settings]
"repository.providers.github.allow" = { value = true, modified = "2024-01-01T00:00:00Z" }
"#;
    let result = validate_corp_toml(content);
    assert!(result.is_ok());
    let file = result.unwrap();
    assert!(file.settings.contains_key("repository.providers.github.allow"));
}

#[test]
fn test_validate_rejects_retired_ai_settings() {
    let content = r#"
[settings]
"ai.anthropic.allow" = { value = true, modified = "2024-01-01T00:00:00Z" }
"#;
    let error = validate_corp_toml(content).unwrap_err().to_string();
    assert!(error.contains("retired AI setting id ai.anthropic.allow"));
}

#[test]
fn test_validate_empty_corp_toml() {
    let result = validate_corp_toml("");
    assert!(result.is_ok());
    assert!(result.unwrap().settings.is_empty());
}

#[test]
fn test_validate_invalid_toml_syntax() {
    let result = validate_corp_toml("this is not [ valid toml {{{");
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("invalid corp TOML"));
}

#[test]
fn test_validate_toml_with_unknown_keys() {
    let content = r#"
[settings]
"future.setting.v99" = { value = "hello", modified = "2024-01-01T00:00:00Z" }
"#;
    assert!(validate_corp_toml(content).is_ok());
}

#[test]
fn test_validate_toml_wrong_types() {
    // Raw string without SettingEntry wrapper should fail
    let content = r#"
[settings]
"repository.providers.github.allow" = "yes"
"#;
    assert!(validate_corp_toml(content).is_err());
}

#[test]
fn test_refresh_interval_parsing() {
    assert_eq!(parse_refresh_interval("refresh_policy = \"12h\"\n\n[settings]\n"), 12);
    assert_eq!(parse_refresh_interval("[settings]\n"), DEFAULT_REFRESH_INTERVAL_HOURS);
}

#[test]
fn test_refresh_interval_zero_means_no_refresh() {
    assert_eq!(parse_refresh_interval("refresh_policy = \"0h\"\n\n[settings]\n"), 0);
}

#[test]
fn test_corp_source_roundtrip() {
    let source = CorpSource {
        url: Some("https://example.com/corp.toml".into()),
        file_path: None,
        fetched_at: 1718444400,
        etag: Some("\"abc123\"".into()),
        content_hash: "a".repeat(64),
        refresh_interval_hours: 12,
    };
    let json = serde_json::to_string(&source).unwrap();
    let rt: CorpSource = serde_json::from_str(&json).unwrap();
    assert_eq!(rt.url, source.url);
    assert_eq!(rt.etag, source.etag);
    assert_eq!(rt.refresh_interval_hours, 12);
    assert_eq!(rt.fetched_at, 1718444400);
    assert!(rt.file_path.is_none());
}

fn tmp_dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn sample_source() -> CorpSource {
    CorpSource {
        url: Some("https://example.com/corp.toml".into()),
        file_path: None,
        fetched_at: 1_718_000_000,
        etag: None,
        content_hash: "h".repeat(64),
        refresh_interval_hours: 6,
    }
}

#[tokio::test]
async fn fetch_corp_config_rejects_bare_file_path_source() {
    let dir = tmp_dir();
    let corp_path = dir.path().join("corp.toml");
    std::fs::write(&corp_path, "refresh_policy = \"6h\"\n").unwrap();
    let error = fetch_corp_config(&corp_path.display().to_string()).await.unwrap_err();

    assert!(
        format!("{error:#}").contains("corp config source must be a URL"),
        "{error:#}"
    );
}

#[tokio::test]
async fn fetch_corp_config_rejects_file_url_shorthand_path_source() {
    let error = fetch_corp_config("file:corp.toml").await.unwrap_err();

    assert!(
        format!("{error:#}").contains("corp config file URL must start with file://"),
        "{error:#}"
    );
}

#[tokio::test]
async fn fetch_corp_config_accepts_file_url_source() {
    let dir = tmp_dir();
    let corp_path = dir.path().join("corp.toml");
    std::fs::write(&corp_path, "refresh_policy = \"6h\"\n").unwrap();
    let source = format!("file://{}", corp_path.display());

    let (body, etag) = fetch_corp_config(&source).await.expect("file URL corp config fetches");

    assert_eq!(body, "refresh_policy = \"6h\"\n");
    assert!(etag.is_none());
}

#[tokio::test]
async fn provision_rejects_remote_http_before_network_or_install() {
    let dir = tmp_dir();
    let error = provision_from_source(dir.path(), "http://127.0.0.1:9/corp.toml")
        .await
        .unwrap_err();

    assert!(format!("{error:#}").contains("requires HTTPS"), "{error:#}");
    assert!(!dir.path().join("corp.toml").exists());
    assert!(!dir.path().join("corp-source.json").exists());
}

#[test]
fn remote_corp_authority_rejects_downgrades_and_url_credentials() {
    assert!(validate_remote_source(&Url::parse("https://corp.example/config.toml").unwrap()).is_ok());
    for source in [
        "http://corp.example/config.toml",
        "https://user:secret@corp.example/config.toml",
        "file:///etc/capsem/corp.toml",
    ] {
        assert!(
            validate_remote_source(&Url::parse(source).unwrap()).is_err(),
            "{source}"
        );
    }
}

#[test]
fn parse_refresh_interval_rejects_negative() {
    // Negative values must fall back to the default rather than wrap.
    let content = "refresh_policy = \"-5h\"\n";
    assert_eq!(parse_refresh_interval(content), DEFAULT_REFRESH_INTERVAL_HOURS);
}

#[test]
fn parse_refresh_interval_ignores_wrong_type() {
    let content = "refresh_policy = \"twelve\"\n";
    assert_eq!(parse_refresh_interval(content), DEFAULT_REFRESH_INTERVAL_HOURS);
}

#[test]
fn parse_refresh_interval_on_invalid_toml_returns_default() {
    assert_eq!(parse_refresh_interval("{{ not toml"), DEFAULT_REFRESH_INTERVAL_HOURS);
}

#[test]
fn install_corp_config_writes_both_files_and_creates_dir() {
    let dir = tmp_dir();
    let nested = dir.path().join("capsem-home");
    let source = sample_source();
    install_corp_config(&nested, "refresh_policy = \"6h\"\n", &source).unwrap();

    assert!(nested.join("corp.toml").exists());
    assert!(nested.join("corp-source.json").exists());

    let corp = std::fs::read_to_string(nested.join("corp.toml")).unwrap();
    assert!(corp.contains("refresh_policy = \"6h\""));

    let roundtrip: CorpSource =
        serde_json::from_str(&std::fs::read_to_string(nested.join("corp-source.json")).unwrap()).unwrap();
    assert_eq!(roundtrip.refresh_interval_hours, 6);
}

#[test]
fn read_corp_source_missing_returns_none() {
    let dir = tmp_dir();
    assert!(read_corp_source(dir.path()).is_none());
}

#[test]
fn read_corp_source_invalid_json_returns_none() {
    let dir = tmp_dir();
    std::fs::write(dir.path().join("corp-source.json"), "not json").unwrap();
    assert!(read_corp_source(dir.path()).is_none());
}

#[test]
fn read_corp_source_roundtrips_installed_data() {
    let dir = tmp_dir();
    let source = sample_source();
    install_corp_config(dir.path(), "", &source).unwrap();
    let got = read_corp_source(dir.path()).unwrap();
    assert_eq!(got.url, source.url);
    assert_eq!(got.refresh_interval_hours, source.refresh_interval_hours);
    assert_eq!(got.content_hash, source.content_hash);
}

#[test]
fn install_inline_corp_config_validates_and_writes() {
    let dir = tmp_dir();
    let content = "refresh_policy = \"3h\"\n\n[settings]\n";
    install_inline_corp_config(dir.path(), content).unwrap();

    let src = read_corp_source(dir.path()).unwrap();
    assert!(src.url.is_none());
    assert!(src.file_path.is_none());
    assert_eq!(src.refresh_interval_hours, 3);
    assert_eq!(src.content_hash.len(), 64); // blake3 hex
}

#[test]
fn install_inline_corp_config_rejects_invalid_toml() {
    let dir = tmp_dir();
    let err = install_inline_corp_config(dir.path(), "this is [ broken").unwrap_err();
    assert!(err.to_string().contains("invalid corp TOML"));
    assert!(!dir.path().join("corp.toml").exists());
}

#[tokio::test]
async fn refresh_noops_when_no_source_file() {
    let dir = tmp_dir();
    // No corp-source.json exists; must not panic or create anything.
    assert!(fetch_corp_refresh(dir.path()).await.is_none());
    assert!(!dir.path().join("corp.toml").exists());
}

#[tokio::test]
async fn refresh_noops_when_provisioned_from_file() {
    let dir = tmp_dir();
    let mut source = sample_source();
    source.url = None;
    source.file_path = Some("/tmp/local.toml".into());
    install_corp_config(dir.path(), "[settings]\n", &source).unwrap();

    assert!(fetch_corp_refresh(dir.path()).await.is_none());
    // corp.toml must remain untouched.
    let body = std::fs::read_to_string(dir.path().join("corp.toml")).unwrap();
    assert_eq!(body, "[settings]\n");
}

#[tokio::test]
async fn refresh_noops_when_interval_zero() {
    let dir = tmp_dir();
    let mut source = sample_source();
    source.refresh_interval_hours = 0;
    source.fetched_at = 0; // Ancient — but interval=0 disables refresh.
    install_corp_config(dir.path(), "[settings]\n", &source).unwrap();

    assert!(fetch_corp_refresh(dir.path()).await.is_none());
    let body = std::fs::read_to_string(dir.path().join("corp.toml")).unwrap();
    assert_eq!(body, "[settings]\n");
}

#[tokio::test]
async fn refresh_noops_when_not_yet_stale() {
    let dir = tmp_dir();
    let mut source = sample_source();
    source.fetched_at = now_secs(); // Fresh — TTL not expired.
    source.refresh_interval_hours = 24;
    install_corp_config(dir.path(), "[settings]\n", &source).unwrap();

    assert!(fetch_corp_refresh(dir.path()).await.is_none());
    // Body still the original; no network call attempted.
    let body = std::fs::read_to_string(dir.path().join("corp.toml")).unwrap();
    assert_eq!(body, "[settings]\n");
}

/// A config from a file:// source whose refresh interval has passed.
fn stale_file_source(dir: &Path, upstream: &str) -> CorpSource {
    std::fs::write(dir.join("upstream.toml"), upstream).unwrap();
    let mut source = sample_source();
    source.url = Some(format!("file://{}", dir.join("upstream.toml").display()));
    source.fetched_at = 0;
    source.refresh_interval_hours = 1;
    install_corp_config(dir, "refresh_policy = \"1h\"\n", &source).unwrap();
    source
}

#[tokio::test]
async fn a_stale_config_is_replaced_by_its_source() {
    let dir = tmp_dir();
    stale_file_source(dir.path(), "refresh_policy = \"9h\"\n");
    let refresh = fetch_corp_refresh(dir.path()).await.unwrap();
    install_corp_refresh(dir.path(), refresh).unwrap();
    let body = std::fs::read_to_string(dir.path().join("corp.toml")).unwrap();
    assert_eq!(body, "refresh_policy = \"9h\"\n");
    let source = read_corp_source(dir.path()).unwrap();
    assert_eq!(source.refresh_interval_hours, 9);
    assert!(source.fetched_at > 0);
}

#[tokio::test]
async fn a_config_changed_during_its_refresh_is_kept() {
    let dir = tmp_dir();
    stale_file_source(dir.path(), "refresh_policy = \"9h\"\n");
    let refresh = fetch_corp_refresh(dir.path()).await.unwrap();
    install_inline_corp_config(dir.path(), "refresh_policy = \"7h\"\n").unwrap();
    install_corp_refresh(dir.path(), refresh).unwrap();
    let body = std::fs::read_to_string(dir.path().join("corp.toml")).unwrap();
    assert_eq!(body, "refresh_policy = \"7h\"\n");
}

#[tokio::test]
async fn an_unchanged_or_unreadable_source_keeps_the_config() {
    let dir = tmp_dir();
    let installed = stale_file_source(dir.path(), "this is [ broken");
    assert!(fetch_corp_refresh(dir.path()).await.is_none());

    let mut checked = installed.clone();
    checked.fetched_at = 77;
    let unchanged = CorpRefresh {
        replaces: installed,
        source: checked,
        content: None,
    };
    install_corp_refresh(dir.path(), unchanged).unwrap();
    assert_eq!(read_corp_source(dir.path()).unwrap().fetched_at, 77);
    let body = std::fs::read_to_string(dir.path().join("corp.toml")).unwrap();
    assert_eq!(body, "refresh_policy = \"1h\"\n");
}

/// An HTTP answer without a declared length, as a hostile or broken source sends.
async fn answer_without_length(body: Vec<u8>) -> Response {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = stream.read(&mut [0; 4096]).await;
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n").await;
        let _ = stream.write_all(&body).await;
    });
    reqwest::get(format!("http://{address}/corp.toml")).await.unwrap()
}

#[tokio::test]
async fn a_remote_config_is_read_up_to_its_limit_and_no_further() {
    let largest = vec![b'#'; MAX_CORP_CONFIG_BYTES];
    let body = read_remote_body(answer_without_length(largest).await).await.unwrap();
    assert_eq!(body.len(), MAX_CORP_CONFIG_BYTES);

    let error = read_remote_body(answer_without_length(vec![b'#'; MAX_CORP_CONFIG_BYTES + 1]).await)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("larger than"), "{error:#}");
}

#[tokio::test]
async fn a_local_config_past_the_limit_is_refused() {
    let dir = tmp_dir();
    let path = dir.path().join("corp.toml");
    std::fs::write(&path, vec![b'#'; MAX_CORP_CONFIG_BYTES + 1]).unwrap();

    let error = fetch_corp_config(&format!("file://{}", path.display()))
        .await
        .unwrap_err();

    assert!(format!("{error:#}").contains("larger than"), "{error:#}");
}
