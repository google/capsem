use super::*;
use std::collections::HashMap;
mod catalog_sources;

#[test]
fn local_settings_reject_authored_profile_rules_without_rewriting_them() {
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("settings.toml");
    for input in [
        "[profiles.rules]\n",
        "[profiles.rules.example]\ninvalid = true\n",
        r#"["\u0070rofiles"."rules"]"#,
        "profiles.rules = {}\n",
    ] {
        std::fs::write(&user, input).unwrap();
        let error = load_local_settings_file(&user).unwrap_err();
        assert!(error.contains("[profiles.rules]"), "{error}");
        assert!(error.contains("Settings → Environments"), "{error}");
        assert_eq!(std::fs::read_to_string(&user).unwrap(), input);
    }
    std::fs::write(&user, "# [profiles.rules]\n[profiles]\n").unwrap();
    assert!(load_local_settings_file(&user).is_ok());
}

#[test]
fn profile_rules_in_existing_rule_packs_and_corporate_documents_still_load() {
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("settings.toml");
    let corporate = root.path().join("corp.toml");
    let source = "[profiles.rules.example]\nname = 'example'\naction = 'block'\nmatch = 'has(http.host)'\n";
    std::fs::write(root.path().join("rules.toml"), source).unwrap();
    std::fs::write(&corporate, source).unwrap();
    std::fs::write(&user, "[rule_files]\nenforcement = 'rules.toml'\n").unwrap();
    let (settings, corp) = policy_files_from_paths(Some(&user), &[corporate]).unwrap();
    assert!(settings.profiles.rules.contains_key("example"));
    assert!(corp.profiles.rules.contains_key("example"));
    assert!(write_local_settings_document(&user, &settings).is_err());
    assert_eq!(
        std::fs::read_to_string(&user).unwrap(),
        "[rule_files]\nenforcement = 'rules.toml'\n"
    );
}

#[test]
fn enforcing_policy_refuses_any_broken_corporate_file() {
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("settings.toml");
    let first = root.path().join("system-corp.toml");
    let second = root.path().join("local-corp.toml");
    std::fs::write(&user, "[plugins.credential_broker]\nmode = 'rewrite'\n").unwrap();
    std::fs::write(&first, "[plugins.credential_broker]\nmode = 'disable'\n").unwrap();
    std::fs::write(&second, "broken = [").unwrap();
    let paths = [first.clone(), second.clone()];
    assert!(policy_files_from_paths(Some(&user), &paths).is_err());
    std::fs::write(&second, "[plugins.credential_broker]\nmode = 'rewrite'\n").unwrap();
    let (user, corp) = policy_files_from_paths(Some(&user), &paths).unwrap();
    assert_eq!(
        crate::net::policy_config::merge_plugin_policy(&user, &corp)["credential_broker"].mode,
        capsem_config::SecurityPluginMode::Disable
    );
    std::fs::write(&first, "broken = [").unwrap();
    assert!(policy_files_from_paths(None, &paths).is_err());
}

#[test]
fn managed_policy_load_preserves_host_settings_and_corp_priority() {
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("settings.toml");
    let system = root.path().join("system-corp.toml");
    let local = root.path().join("user-corp.toml");
    std::fs::write(
        &user,
        "[managed_sessions]\nlease_seconds = 900\nrenew_after_seconds = 120\n",
    )
    .unwrap();
    std::fs::write(
        &system,
        "[managed_sessions]\nlease_seconds = 180\nrenew_after_seconds = 30\n",
    )
    .unwrap();
    std::fs::write(
        &local,
        "[managed_sessions]\nlease_seconds = 600\nrenew_after_seconds = 100\n",
    )
    .unwrap();
    let paths = [system.clone(), local];
    let policy = managed_session_policy_from_paths(Some(&user), &paths).unwrap();
    assert_eq!(policy.lease_seconds, 180);
    assert_eq!(policy.renew_after_seconds, 30);
    assert_eq!(policy.tombstone_seconds, 86_400);
    let file = load_local_settings_file(&user).unwrap();
    write_settings_file(&user, &file).unwrap();
    assert_eq!(
        load_local_settings_file(&user).unwrap().managed_sessions,
        file.managed_sessions
    );
    // A malformed corporate constraint cannot silently become an empty policy.
    std::fs::write(&system, "[managed_sessions]\nlease_seconds = 0\n").unwrap();
    assert!(managed_session_policy_from_paths(Some(&user), &paths).is_err());
}

#[test]
fn load_settings_file_missing_returns_default() {
    let result = load_settings_file(Path::new("/nonexistent/path/settings.toml"));
    assert!(result.is_ok());
    let file = result.unwrap();
    assert!(file.settings.is_empty());
}

#[test]
fn load_settings_file_invalid_toml() {
    let tmp = std::env::temp_dir().join("capsem-test-invalid.toml");
    std::fs::write(&tmp, "this is not valid { toml !!!").unwrap();
    let result = load_settings_file(&tmp);
    assert!(result.is_err());
    std::fs::remove_file(&tmp).ok();
}

#[test]
fn load_settings_file_empty_file() {
    let tmp = std::env::temp_dir().join("capsem-test-empty.toml");
    std::fs::write(&tmp, "").unwrap();
    let result = load_settings_file(&tmp);
    assert!(result.is_ok());
    std::fs::remove_file(&tmp).ok();
}

#[test]
fn write_then_load_roundtrip() {
    let tmp = std::env::temp_dir().join("capsem-test-roundtrip.toml");
    let mut file = SettingsFile::default();
    file.settings.insert(
        "test.key".into(),
        crate::net::policy_config::types::SettingEntry {
            value: SettingValue::Text("hello".into()),
            modified: "2024-01-01T00:00:00Z".into(),
        },
    );
    write_settings_file(&tmp, &file).unwrap();
    let loaded = load_settings_file(&tmp).unwrap();
    assert!(loaded.settings.contains_key("test.key"));
    let val = &loaded.settings["test.key"].value;
    assert_eq!(val.as_text(), Some("hello"));
    std::fs::remove_file(&tmp).ok();
}

#[test]
fn load_local_settings_file_accepts_behavior_settings() {
    // The settings.toml of #289: a git identity refused as "owned by corp"
    // failed every `capsem run` at "load the policy inputs".
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        tmp.path(),
        r#"
[settings]
"repository.git.identity.author_name" = { value = "Test User", modified = "2026-01-01T00:00:00Z" }
"security.services.registry.npm.allow" = { value = false, modified = "2026-01-01T00:00:00Z" }
"vm.resources.cpu_count" = { value = 8, modified = "2026-01-01T00:00:00Z" }
"#,
    )
    .unwrap();

    let file = load_local_settings_file(tmp.path()).expect("behavior settings load from settings.toml");
    assert_eq!(
        file.settings["repository.git.identity.author_name"].value.as_text(),
        Some("Test User")
    );
    assert_eq!(
        file.settings["security.services.registry.npm.allow"].value,
        SettingValue::Bool(false)
    );
    assert_eq!(file.settings["vm.resources.cpu_count"].value, SettingValue::Number(8));
}

#[test]
fn load_local_settings_file_still_refuses_corp_only_sections() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        tmp.path(),
        r#"
[corp.rules.block_example]
name = "block_example"
action = "block"
priority = -10
match = 'http.host == "example.invalid"'
"#,
    )
    .unwrap();

    let error = load_local_settings_file(tmp.path()).expect_err("corp rules stay corp-only");
    assert!(error.contains("settings.toml cannot define corp.rules"), "{error}");
}

#[test]
fn load_local_settings_file_accepts_ui_preferences() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        tmp.path(),
        r#"
[settings."appearance.dark_mode"]
value = true
modified = "2026-06-11T00:00:00Z"
"#,
    )
    .unwrap();

    let file = load_local_settings_file(tmp.path()).expect("ui settings load");
    assert!(file.settings.contains_key("appearance.dark_mode"));
}

#[test]
fn corp_file_loads_ui_preferences() {
    // Corp may set any registry id, and a corp-set id is locked for the user.
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        tmp.path(),
        r#"
[settings."app.auto_update"]
value = true
modified = "2026-06-11T00:00:00Z"
"#,
    )
    .unwrap();

    let file = load_settings_file(tmp.path()).expect("corp may set a ui preference");
    assert_eq!(file.settings["app.auto_update"].value, SettingValue::Bool(true));
}

#[test]
fn corp_file_loads_constraints() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        tmp.path(),
        r#"
refresh_policy = "24h"

[settings."vm.resources.cpu_count"]
value = 8
modified = "2026-06-11T00:00:00Z"

[corp.rules.block_example]
name = "block_example"
action = "block"
priority = -10
match = 'http.host == "example.invalid"'
"#,
    )
    .unwrap();

    let file = load_settings_file(tmp.path()).expect("corp constraints load");
    assert!(file.settings.contains_key("vm.resources.cpu_count"));
    assert!(file.corp.rules.contains_key("block_example"));
}

#[test]
fn settings_file_parses_rule_file_references() {
    let file: SettingsFile = toml::from_str(
        r#"
[rule_files]
enforcement = "profiles/base/enforcement.toml"
sigma = "profiles/base/detection.yaml"

[corp_rule_files]
sigma_output_endpoint = "https://security.example.invalid/capsem/sigma"
"#,
    )
    .expect("rule file references parse");

    assert_eq!(
        file.rule_files.enforcement.as_deref(),
        Some("profiles/base/enforcement.toml")
    );
    assert_eq!(file.rule_files.sigma.as_deref(), Some("profiles/base/detection.yaml"));
    assert_eq!(
        file.corp_rule_files.sigma_output_endpoint.as_deref(),
        Some("https://security.example.invalid/capsem/sigma")
    );
}

#[test]
fn load_referenced_enforcement_rules_resolves_relative_to_settings_file() {
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("settings.toml");
    let rules_dir = dir.path().join("profiles").join("base");
    std::fs::create_dir_all(&rules_dir).unwrap();
    std::fs::write(
        rules_dir.join("enforcement.toml"),
        r#"
[profiles.rules.skill_loaded]
name = "skill_loaded"
action = "allow"
detection_level = "informational"
match = 'file.read.path.matches("(^|.*/)skills/.+\\.md$") && file.read.ext == "md"'
"#,
    )
    .unwrap();
    std::fs::write(
        &settings_path,
        r#"
[rule_files]
enforcement = "profiles/base/enforcement.toml"
"#,
    )
    .unwrap();

    let file = load_settings_file(&settings_path).expect("settings load");
    let profile = load_referenced_enforcement_rules(&settings_path, &file).expect("enforcement loads");
    assert!(profile
        .expect("profile exists")
        .profiles
        .rules
        .contains_key("skill_loaded"));
}

#[test]
fn load_referenced_sigma_rules_resolves_relative_to_settings_file() {
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("settings.toml");
    let rules_dir = dir.path().join("profiles").join("base");
    std::fs::create_dir_all(&rules_dir).unwrap();
    std::fs::write(
        rules_dir.join("detection.yaml"),
        r#"
title: OpenAI Traffic To Unexpected Endpoint
id: 11111111-1111-4111-8111-111111111111
logsource:
  product: capsem
  service: security_event
detection:
  selection_model:
    model.provider: openai
  filter_approved_endpoint:
    http.host: api.openai.com
  condition: selection_model and not filter_approved_endpoint
level: high
capsem:
  action: block
  reason: OpenAI traffic must use the approved endpoint.
"#,
    )
    .unwrap();
    std::fs::write(
        &settings_path,
        r#"
[rule_files]
sigma = "profiles/base/detection.yaml"
"#,
    )
    .unwrap();

    let file = load_settings_file(&settings_path).expect("settings load");
    let profile = load_referenced_sigma_rules(&settings_path, &file).expect("sigma loads");
    let profile = profile.expect("profile exists");
    let rule = profile
        .profiles
        .rules
        .get("openai_traffic_to_unexpected_endpoint")
        .expect("derived Sigma rule");
    assert_eq!(rule.action, super::super::SecurityRuleAction::Block);
    assert_eq!(rule.detection_level, Some(super::super::DetectionLevel::High));
    assert_eq!(
        rule.condition,
        r#"model.provider == "openai" && http.host != "api.openai.com""#
    );
}

#[test]
fn migrate_setting_ids_does_not_resurrect_retired_web_decision_keys() {
    let mut file = SettingsFile::default();
    file.settings.insert(
        "web.defaults.allow_read".into(),
        crate::net::policy_config::types::SettingEntry {
            value: SettingValue::Bool(true),
            modified: "2024-01-01".into(),
        },
    );
    migrate_setting_ids(&mut file);
    assert!(file.settings.contains_key("web.defaults.allow_read"));
    assert!(!file.settings.contains_key("security.web.allow_read"));
}

#[test]
fn migrate_setting_ids_still_renames_live_service_keys() {
    let mut file = SettingsFile::default();
    file.settings.insert(
        "web.search.google.allow".into(),
        crate::net::policy_config::types::SettingEntry {
            value: SettingValue::Bool(false),
            modified: "old".into(),
        },
    );
    migrate_setting_ids(&mut file);
    assert!(!file.settings.contains_key("web.search.google.allow"));
    let val = file.settings["security.services.search.google.allow"]
        .value
        .as_bool()
        .unwrap();
    assert!(!val);
}

#[test]
fn can_write_corp_settings_always_false() {
    assert!(!can_write_corp_settings());
}

/// Env-var resolution tests run serially in a single test to avoid races with
/// other tests mutating the same process-global env vars under parallel
/// execution.
#[test]
fn env_var_path_resolution() {
    let _guard = crate::credential_broker::TEST_ENV_LOCK.blocking_lock();

    // Snapshot prior values so we can restore them at the end.
    let prev_corp = std::env::var("CAPSEM_CORP_CONFIG").ok();

    // Local settings are rooted by CAPSEM_HOME.
    let _capsem_paths =
        capsem_foundation::paths::CapsemPathsGuard::redirect(std::path::Path::new("/tmp/custom-capsem-home"));
    assert_eq!(
        settings_config_path(),
        Some(std::path::PathBuf::from("/tmp/custom-capsem-home/settings.toml"))
    );

    // Corp override via env, exclusive of every other corp path.
    std::env::set_var("CAPSEM_CORP_CONFIG", "/tmp/custom-corp.toml");
    assert_eq!(
        corp_config_paths(),
        vec![std::path::PathBuf::from("/tmp/custom-corp.toml")]
    );
    std::env::remove_var("CAPSEM_CORP_CONFIG");

    // Restore any prior values.
    match prev_corp {
        Some(v) => std::env::set_var("CAPSEM_CORP_CONFIG", v),
        None => std::env::remove_var("CAPSEM_CORP_CONFIG"),
    }
}

#[test]
fn load_settings_and_corp_files_preserves_direct_corp_rule_groups_from_env_config() {
    let _guard = crate::credential_broker::TEST_ENV_LOCK.blocking_lock();
    let tmp = tempfile::tempdir().unwrap();
    let settings_home = tmp.path().join("capsem-home");
    let settings_path = settings_home.join("settings.toml");
    let corp_path = tmp.path().join("corp.toml");
    std::fs::create_dir_all(&settings_home).unwrap();
    std::fs::write(&settings_path, "").unwrap();
    std::fs::write(
        &corp_path,
        r#"
[corp.rules.block_local_deny_target]
name = "block_local_deny_target"
action = "block"
priority = -100
detection_level = "high"
reason = "Loader regression proof."
match = 'http.host == "127.0.0.1" && http.path == "/deny-target"'

[plugins.credential_broker]
mode = "rewrite"

[network.dns]
upstreams = ["127.0.0.1:5353"]
        "#,
    )
    .unwrap();

    let prev_corp = std::env::var("CAPSEM_CORP_CONFIG").ok();
    let _capsem_paths = capsem_foundation::paths::CapsemPathsGuard::redirect(&settings_home);
    std::env::set_var("CAPSEM_CORP_CONFIG", &corp_path);
    let (_, corp) = load_settings_and_corp_files();
    match prev_corp {
        Some(v) => std::env::set_var("CAPSEM_CORP_CONFIG", v),
        None => std::env::remove_var("CAPSEM_CORP_CONFIG"),
    }

    assert!(
        corp.corp.rules.contains_key("block_local_deny_target"),
        "direct corp rules must not be dropped by load_settings_and_corp_files"
    );
    assert!(
        corp.plugins.contains_key("credential_broker"),
        "corp plugin policy must not be dropped by load_settings_and_corp_files"
    );
    assert_eq!(corp.network.dns.upstreams, vec!["127.0.0.1:5353"]);
}

#[test]
fn load_settings_file_rejects_retired_mcp_policy_keys() {
    let dir = tempfile::tempdir().unwrap();
    for retired in [
        r#"[mcp]
global_policy = "block"
"#,
        r#"[mcp]
default_tool_permission = "warn"
"#,
        r#"[mcp.tool_permissions]
local__echo = "block"
"#,
    ] {
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, retired).unwrap();
        let error = load_settings_file(&path).unwrap_err();
        assert!(error.contains("retired MCP policy key"), "unexpected error: {error}");
    }
}

/// The document is parsed once, so retired `ai.*` ids are found on the typed
/// map: still refused, and always the first by name, whether or not the rest
/// of the file parses.
#[test]
fn load_settings_file_rejects_retired_ai_setting_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    let retired = r#"
[settings."ai.openai.allow"]
value = true
modified = "2026-01-01T00:00:00Z"

[settings."ai.anthropic.allow"]
value = true
modified = "2026-01-01T00:00:00Z"
"#;
    for content in [retired.to_string(), format!("{retired}\nunknown_section = 1\n")] {
        std::fs::write(&path, content).unwrap();
        let error = load_settings_file(&path).unwrap_err();
        assert!(
            error.contains("retired AI setting id ai.anthropic.allow"),
            "unexpected error: {error}"
        );
    }
}

#[test]
fn validate_setting_value_allows_non_file_values() {
    assert!(validate_setting_value("any.id", &SettingValue::Bool(true)).is_ok());
    assert!(validate_setting_value("any.id", &SettingValue::Number(1)).is_ok());
    assert!(validate_setting_value("any.id", &SettingValue::Text("x".into())).is_ok());
}

#[test]
fn validate_setting_value_accepts_empty_json_file() {
    let v = SettingValue::File {
        path: "/tmp/out.json".into(),
        content: String::new(),
    };
    // Empty content is allowed for .json paths (no JSON parse performed).
    assert!(validate_setting_value("cfg.id", &v).is_ok());
}

#[test]
fn validate_setting_value_rejects_bad_json_content() {
    let v = SettingValue::File {
        path: "/tmp/out.json".into(),
        content: "not json at all".into(),
    };
    let err = validate_setting_value("cfg.id", &v).unwrap_err();
    assert!(err.contains("invalid JSON for cfg.id"));
}

#[test]
fn validate_setting_value_accepts_non_json_file_content() {
    // Non-.json paths skip JSON validation.
    let v = SettingValue::File {
        path: "/tmp/out.conf".into(),
        content: "arbitrary text".into(),
    };
    assert!(validate_setting_value("cfg.id", &v).is_ok());
}

#[test]
fn validate_setting_value_rejects_invalid_path() {
    // capsem_proto::validate_file_path rejects traversal/relative paths.
    let v = SettingValue::File {
        path: "../etc/passwd".into(),
        content: "x".into(),
    };
    let err = validate_setting_value("cfg.id", &v).unwrap_err();
    assert!(err.contains("invalid path for cfg.id"));
}

#[test]
fn batch_update_settings_empty_changes_is_noop() {
    let changes: HashMap<String, SettingValue> = HashMap::new();
    let applied = batch_update_settings(&changes).unwrap();
    assert!(applied.is_empty());
}

#[test]
fn corporate_environment_plugins_preserve_first_whole_entry_through_actual_file_loading() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first.toml");
    let second = root.path().join("second.toml");
    std::fs::write(&first,"[environment_plugins.pii_filter.inbound]\nmode='block'\n[environment_plugins.pii_filter.inbound.options]\nemail=false").unwrap();
    std::fs::write(
        &second,
        "[environment_plugins.pii_filter.outbound]\nmode='rewrite'\n[environment_plugins.utf8_guard]\nmode='block'",
    )
    .unwrap();
    let (_, corporate) = policy_files_from_paths(None, &[first.clone(), second.clone()]).unwrap();
    let plugins = corporate.environment_plugins.unwrap();
    assert_eq!(
        plugins.pii_filter.as_ref().unwrap().inbound.mode,
        capsem_config::SecurityPluginMode::Block
    );
    assert_eq!(
        plugins.pii_filter.as_ref().unwrap().outbound.mode,
        capsem_config::SecurityPluginMode::Disable
    );
    assert_eq!(
        plugins.utf8_guard.as_ref().unwrap().mode,
        capsem_config::SecurityPluginMode::Block
    );
    assert!(load_local_settings_file(&first).is_err());
    std::fs::write(second, "[environment_plugins.credential_broker]\nmode='disable'").unwrap();
    assert!(policy_files_from_paths(None, &[first, root.path().join("second.toml")]).is_err());
}
