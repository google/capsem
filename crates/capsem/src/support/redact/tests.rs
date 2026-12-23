use super::*;

fn redact_line(line: &str) -> String {
    String::from_utf8(redact_line_bytes(line.as_bytes())).unwrap()
}

#[test]
fn bearer_token_in_log_line_is_redacted() {
    let line = r#"GET /v1/messages HTTP/1.1, Authorization: Bearer sk-ant-abcdefghijklmnopqrstuv"#;
    let r = redact_line(line);
    assert!(r.contains("Bearer <redacted>"), "{r}");
    assert!(!r.contains("sk-ant-abcdefghijklmnopqrstuv"));
}

#[test]
fn anthropic_key_prefix_is_redacted() {
    let line = "loaded ANTHROPIC_API_KEY=sk-ant-api03_abcdefghijklmnopqrstuvwxyz";
    let r = redact_line(line);
    assert!(r.contains("<redacted-key>"), "{r}");
    assert!(!r.contains("sk-ant-api03_abcdefghijklmnopqrstuvwxyz"));
}

#[test]
fn google_key_prefix_is_redacted() {
    let line = "key=AIzaSyABCDEFGHIJKLMNOPQRSTUVWXYZ-1234";
    let r = redact_line(line);
    assert!(r.contains("<redacted-key>"), "{r}");
}

#[test]
fn slack_xoxb_token_is_redacted() {
    let token = format!("{}{}", "xox", "b-1234567890-aBcDeFgHiJkLmNoPqRsTuVwX");
    let line = format!("Slack token={token}");
    let r = redact_line(&line);
    assert!(r.contains("<redacted-key>"), "{r}");
    assert!(!r.contains(&token), "{r}");
}

#[test]
fn home_path_is_normalized() {
    let line = r#"opening file at /Users/elie/git/capsem/crates/capsem/src/main.rs"#;
    let r = redact_line(line);
    assert!(r.starts_with("opening file at ~/"), "{r}");
    assert!(!r.contains("/Users/elie/"));
}

#[test]
fn lines_with_no_secrets_are_unchanged() {
    let line = "INFO capsem-process starting up";
    assert_eq!(redact_line(line), line);
}

// F10: adversarial-shape fixtures from the followups audit. Each
// asserts the redactor does NOT leak the secret even when the input is
// shaped to evade the simple pattern matchers.

#[test]
fn openai_proj_key_prefix_redacted() {
    // sk-proj-... is the modern OpenAI form; same regex catches it
    // because the literal prefix is `sk-`.
    let line = "OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwxyz1234567890";
    let r = redact_line(line);
    assert!(r.contains("<redacted-key>"), "{r}");
    assert!(!r.contains("abcdefghijklmnopqrstuvwxyz1234567890"));
}

#[test]
fn bearer_with_extra_whitespace_redacted() {
    let line = "Authorization:    Bearer    sk-very-long-secret-token-12345";
    let r = redact_line(line);
    // The header prefix is now kept verbatim so JSON-shaped lines survive
    // redaction, which means the original spacing survives with it. What has
    // to hold is that the credential is gone.
    assert!(r.contains("<redacted>"), "{r}");
    assert!(!r.contains("sk-very-long-secret-token-12345"));
}

#[test]
fn lowercase_authorization_redacted() {
    // The bearer regex is case-insensitive on the `Authorization` keyword.
    let line = "authorization: Bearer sk-pleaseredactthis-12345678";
    let r = redact_line(line);
    assert!(r.contains("Bearer <redacted>"), "{r}");
}

#[test]
fn home_path_with_special_chars_collapsed() {
    let line = "/Users/co-work.doe-1/project/file.rs";
    let r = redact_line(line);
    assert!(r.starts_with("~/"), "{r}");
    assert!(!r.contains("/Users/co-work.doe-1/"));
}

#[test]
fn multiple_secrets_in_one_line_all_redacted() {
    let line = "config: ANTHROPIC_KEY=sk-ant-aaaaaaaaaaaaaaaaaaaaaa OPENAI_KEY=sk-bbbbbbbbbbbbbbbbbbbb";
    let r = redact_line(line);
    assert!(!r.contains("aaaaaaaaaaaaaaaaaaaaaa"), "{r}");
    assert!(!r.contains("bbbbbbbbbbbbbbbbbbbb"), "{r}");
}

#[test]
fn binary_garbage_does_not_panic() {
    // Random bytes that happen to contain partial regex matches must not
    // panic the redactor.
    let line = "\x00\x01\x02 sk-aa /Users/x/ \x7f\x7e";
    let _ = redact_line(line);
}

#[test]
fn toml_secret_value_is_redacted() {
    let toml = r#"[provider.anthropic]
api_key = "sk-ant-api03-real-secret-here"
endpoint = "https://api.anthropic.com"
"#;
    let r = redact_config_text(toml);
    assert!(r.contains("api_key = \"<redacted>\""), "{r}");
    assert!(r.contains("endpoint = \"https://api.anthropic.com\""));
    assert!(!r.contains("sk-ant-api03-real-secret-here"));
}

#[test]
fn json_secret_value_is_redacted() {
    let json = r#"{
  "github_token": "ghp_real_secret_here_abc123",
  "endpoint": "https://api.github.com"
}"#;
    let r = redact_config_text(json);
    assert!(r.contains("\"github_token\": \"<redacted>\""), "{r}");
    assert!(r.contains("\"endpoint\""));
}

// ── Leaks the redactor used to miss ────────────────────────────────
//
// A redactor is dangerous when it fails to fire, not when it over-redacts.
// Both cases below shipped credentials into support bundles that are meant to
// be attachable to a public bug report.

#[test]
fn json_shaped_authorization_header_is_redacted() {
    // Capsem's own logs are JSON, so this -- not the bare `Authorization:`
    // form -- is the shape a bundle actually carries. The quote between the
    // header name and the colon used to defeat the match entirely.
    let line = r#"{"level":"info","Authorization": "Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig"}"#;
    let r = redact_line(line);

    assert!(!r.contains("eyJhbGciOiJIUzI1NiJ9.payload.sig"), "{r}");
    assert!(r.contains("<redacted>"), "{r}");
}

#[test]
fn json_redaction_leaves_the_line_still_parseable() {
    let line = r#"{"Authorization": "Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig"}"#;
    let r = redact_line(line);

    serde_json::from_str::<serde_json::Value>(&r).unwrap_or_else(|e| panic!("redaction broke the JSON: {e}\n{r}"));
}

#[test]
fn unquoted_and_lowercase_json_authorization_are_both_redacted() {
    for line in [
        r#"{"authorization":"Bearer ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}"#,
        r#"{"AUTHORIZATION" : "Bearer sometokenvalue"}"#,
        "Authorization:Bearer notoken-space",
    ] {
        let r = redact_line(line);
        assert!(r.contains("<redacted>"), "not redacted: {line} -> {r}");
    }
}

#[test]
fn github_tokens_are_redacted() {
    // The config redactor already treats `github_token` as a secret key name,
    // so a bare GitHub token in a log line has to go too.
    for token in [
        "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "gho_BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
        "ghs_CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC",
    ] {
        let r = redact_line(&format!("cloning with {token} from origin"));
        assert!(!r.contains(token), "{token} leaked: {r}");
        assert!(r.contains("<redacted-key>"), "{r}");
    }
}

#[test]
fn the_plain_header_form_still_redacts_and_keeps_its_shape() {
    // Regression guard for the original behaviour while fixing the JSON form.
    let line = "GET /v1 HTTP/1.1, Authorization: Bearer sk-ant-abcdefghijklmnopqrstuv";
    let r = redact_line(line);

    assert!(r.contains("Authorization: Bearer <redacted>"), "{r}");
    assert!(!r.contains("sk-ant-abcdefghijklmnopqrstuv"));
}

#[test]
fn short_provider_keys_stay_untouched_by_design() {
    // The 20-char tail threshold is deliberate: it stops the redactor eating
    // unrelated strings that merely start with `sk-`. Pinned so the threshold
    // is a decision, not an accident.
    let r = redact_line("branch sk-fix and file sk-notes.md");
    assert_eq!(r, "branch sk-fix and file sk-notes.md");
}

#[test]
fn basic_token_auth_and_fine_grained_github_pat_are_redacted() {
    let basic = redact_line("Authorization: Basic dXNlcjpzZWNyZXQ=");
    assert_eq!(basic, "Authorization: Basic <redacted>");
    let token = redact_line(r#"{"Authorization": "Token abcdef123456"}"#);
    assert_eq!(token, r#"{"Authorization": "Token <redacted>"}"#);
    let pat = "github_pat_11AAAAAAA0BBBBBBBBBBBB_CCCCCCCCCCCCCCCCCCCCCCCCCCCC";
    let line = redact_line(&format!("git header {pat}"));
    assert_eq!(line, "git header <redacted-key>");
}

#[test]
fn config_redaction_scrubs_inline_secrets_home_paths_and_private_keys() {
    let cfg = r#"args = ["--flag", "sk-ant-api03-inline-secret-value-123456"]
header = "Authorization: Basic c2VjcmV0OnBhc3M="
workspace = "/Users/alice/work/repo"
private_key = "-----BEGIN PRIVATE KEY-----"
credential = "opaque-cred"
refresh_token = "opaque-refresh"
"client-secret": "opaque-client",
token_limit = 4096
credential_mode = "file"
"#;
    let r = redact_config_text(cfg);
    assert!(!r.contains("sk-ant-api03-inline-secret-value-123456"), "{r}");
    assert!(!r.contains("c2VjcmV0OnBhc3M="), "{r}");
    assert!(!r.contains("/Users/alice/"), "{r}");
    assert!(r.contains("workspace = \"~/work/repo\""), "{r}");
    assert!(!r.contains("BEGIN PRIVATE KEY"), "{r}");
    for value in ["opaque-cred", "opaque-refresh", "opaque-client"] {
        assert!(!r.contains(value), "{r}");
    }
    assert!(r.contains("token_limit = 4096"), "{r}");
    assert!(r.contains("credential_mode = \"file\""), "{r}");
}
