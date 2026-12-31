use super::*;

const RULES: &str = r#"
[access.custom.network]
name = "Approved network"
action = "allow"
match = 'http.host == "approved.example"'
priority = 10
[detection.custom.monitor]
name = "Observe host"
match = 'http.host == "approved.example"'
level = "high"
"#;

#[test]
fn environment_access_and_detection_are_distinct_typed_sections() {
    let doc = EnvironmentDocument::from_toml(&format!("{BASE}{RULES}")).unwrap();
    assert!(EnvironmentDocument::from_toml(&doc.to_toml().unwrap()).unwrap() == doc);
    let draft: EnvironmentDraft = toml::from_str(&format!("name='development'\n{RULES}")).unwrap();
    draft.validate().unwrap();
    for bad in [
        RULES.replace("action = \"allow\"", "action = \"rewrite\""),
        RULES.replace("priority = 10", "priority = -10"),
        RULES.replace("priority = 10", "priority = 10\ncorp_locked = true"),
        RULES.replace("level = \"high\"", "level = \"high\"\naction = \"allow\""),
        RULES.replace("http.host ==", "untrusted.field =="),
        RULES.replace(
            "Approved network",
            &"x".repeat(capsem_proto::ENVIRONMENT_MAX_NAME_BYTES + 1),
        ),
    ] {
        assert!(EnvironmentDocument::from_toml(&format!("{BASE}{bad}")).is_err());
    }
}

#[test]
fn environment_rule_catalog_parameters_require_selected_ids_and_typed_values() {
    let source = r#"name='development'
[[access.catalog.selected]]
id='network'
version='1.0.0'
[access.parameters.network]
enabled=true
port=443
host='approved.example'
methods=['GET','POST']
"#;
    let draft: EnvironmentDraft = toml::from_str(source).unwrap();
    draft.validate().unwrap();
    assert!(!toml::to_string(&draft).unwrap().contains("resolved_"));
    let pinned = source.replace(
        "version='1.0.0'",
        &format!(
            "version='1.0.0'\ncatalog_reference='ghcr.io/google/capsem/rules:stable'\nresolved_digest='sha256:{}'",
            "a".repeat(64)
        ),
    );
    assert!(toml::from_str::<EnvironmentDraft>(&pinned).is_err());
    let canonical = format!("{BASE}{}", pinned.strip_prefix("name='development'\n").unwrap());
    let doc = EnvironmentDocument::from_toml(&canonical).unwrap();
    assert!(EnvironmentDocument::from_toml(&doc.to_toml().unwrap()).unwrap() == doc);
    assert!(!format!("{draft:?}").contains("approved.example"));
    let bad: EnvironmentDraft = toml::from_str(&source.replace("parameters.network", "parameters.missing")).unwrap();
    assert!(bad.validate().is_err());
    let bad: EnvironmentDraft = toml::from_str(&source.replace(
        "approved.example",
        &"x".repeat(capsem_proto::ENVIRONMENT_MAX_CONFIGURATION_TEXT_BYTES + 1),
    ))
    .unwrap();
    assert!(bad.validate().is_err());
    let invalid = format!("{BASE}{RULES}").replace(
        "http.host == \"approved.example\"",
        &"x".repeat(capsem_proto::ENVIRONMENT_MAX_RULE_BYTES + 1),
    );
    assert!(EnvironmentDocument::from_toml(&invalid).is_err());
}

#[test]
fn environment_rule_counts_and_parameter_collections_enforce_exact_bounds() {
    let mut draft: EnvironmentDraft = toml::from_str(&format!("name='development'\n{RULES}")).unwrap();
    let rule = draft.access.custom.remove("network").unwrap();
    for index in 0..capsem_proto::ENVIRONMENT_MAX_RULES {
        draft.access.custom.insert(format!("rule-{index}"), rule.clone());
    }
    draft.validate().unwrap();
    draft.access.custom.insert("too-many".into(), rule);
    assert!(draft.validate().is_err());
    draft.access.custom.clear();
    draft.access.catalog.selected.push(EnvironmentCatalogSelection {
        id: "network".into(),
        version: "1.0.0".into(),
        expected_catalog: None,
    });
    let values = draft.access.parameters.entry("network".into()).or_default();
    for index in 0..capsem_proto::ENVIRONMENT_MAX_CONFIGURATION_ENTRIES {
        values.insert(format!("parameter-{index}"), EnvironmentRuleParameter::Integer(443));
    }
    draft.validate().unwrap();
    draft
        .access
        .parameters
        .get_mut("network")
        .unwrap()
        .insert("extra".into(), EnvironmentRuleParameter::Boolean(true));
    assert!(draft.validate().is_err());
    draft.access.parameters.get_mut("network").unwrap().clear();
    draft.access.parameters.get_mut("network").unwrap().insert(
        "choices".into(),
        EnvironmentRuleParameter::Choices(vec![
            "choice".into();
            capsem_proto::ENVIRONMENT_MAX_CONFIGURATION_ENTRIES
        ]),
    );
    draft.validate().unwrap();
    let EnvironmentRuleParameter::Choices(values) = draft
        .access
        .parameters
        .get_mut("network")
        .unwrap()
        .get_mut("choices")
        .unwrap()
    else {
        panic!("choices")
    };
    values.push("extra".into());
    assert!(draft.validate().is_err());
}

#[test]
fn environment_access_rules_compile_with_user_priority_and_environment_provenance() {
    let rule: EnvironmentAccessRule =
        toml::from_str("name='Network'\naction='block'\npriority=25\nmatch='http.host == \"blocked.example\"'")
            .unwrap();
    let compiled = crate::CompiledSecurityRule::from_environment_access("network", &rule).unwrap();
    assert_eq!(compiled.rule_id, "environment.access.network");
    assert_eq!(compiled.namespace, "environment.access");
    assert_eq!(compiled.provider, "environment");
    assert_eq!(compiled.priority, 25);
    assert!(!compiled.corp_locked && !compiled.default_rule);
    let blocked = serde_json::json!({"http":{"host":"blocked.example"}});
    assert!(compiled.matches_security_event(&blocked).unwrap());
    assert!(!compiled
        .matches_security_event(&serde_json::json!({"http":{"host":"other.example"}}))
        .unwrap());
    let mut disabled = rule.clone();
    disabled.enabled = false;
    let rules = crate::SecurityRuleSet::new(vec![crate::CompiledSecurityRule::from_environment_access(
        "network", &disabled,
    )
    .unwrap()]);
    assert!(rules.evaluate(&blocked).unwrap().matched_rules().is_empty());
    let mut corp = rule.clone();
    corp.priority = Some(-10);
    assert!(crate::CompiledSecurityRule::from_environment_access("network", &corp).is_err());
    let mut invalid = rule;
    invalid.condition = "untrusted.field == \"condition-value-canary\"".into();
    assert!(
        !crate::CompiledSecurityRule::from_environment_access("network", &invalid)
            .unwrap_err()
            .contains("condition-value-canary")
    );
}

#[test]
fn environment_detection_compilation_reports_severity_without_an_access_action() {
    let mut rule: EnvironmentDetectionRule =
        toml::from_str("name='Observe'\nlevel='high'\nmatch='http.host == \"observed.example\"'").unwrap();
    let compiled = crate::CompiledEnvironmentDetectionRule::new("observe", &rule).unwrap();
    assert_eq!(compiled.rule_id, "environment.detection.observe");
    let event = serde_json::json!({"http":{"host":"observed.example"}});
    assert_eq!(compiled.evaluate(&event).unwrap(), Some(crate::DetectionLevel::High));
    assert_eq!(
        compiled
            .evaluate(&serde_json::json!({"http":{"host":"other.example"}}))
            .unwrap(),
        None
    );
    rule.enabled = false;
    assert_eq!(
        crate::CompiledEnvironmentDetectionRule::new("observe", &rule)
            .unwrap()
            .evaluate(&event)
            .unwrap(),
        None
    );
    rule.condition = "unknown.field == \"condition-value-canary\"".into();
    assert!(!crate::CompiledEnvironmentDetectionRule::new("observe", &rule)
        .unwrap_err()
        .contains("condition-value-canary"));
}

#[test]
fn standalone_selected_rule_sections_use_the_canonical_pin_and_parameter_validators() {
    let document = EnvironmentDocument::from_toml(&format!("{BASE}{RULES}")).unwrap();
    document.specification.access.validate().unwrap();
    document.specification.detection.validate().unwrap();
    let mut access = document.specification.access;
    access.catalog.selected.push(EnvironmentCatalogPin {
        id: "preset".into(),
        version: "1.0.0".into(),
        catalog_reference: "ghcr.io/google/capsem/rules:stable".into(),
        resolved_digest: format!("sha256:{}", "a".repeat(64)),
    });
    access.validate().unwrap();
    access.catalog.selected[0].resolved_digest = "invalid".into();
    assert!(access.validate().is_err());
    access.catalog.selected.clear();
    access.parameters.insert("missing".into(), Default::default());
    assert!(access.validate().is_err());
}

/// The network rule of `RULES` with another action and condition.
fn access_rule(action: &str, condition: &str) -> String {
    RULES
        .replace("action = \"allow\"", &format!("action = \"{action}\""))
        .replacen("http.host == \"approved.example\"", condition, 1)
}

#[test]
fn a_draft_refuses_a_rule_that_blocks_or_asks_before_a_file_read() {
    for (action, condition) in [
        ("block", r#"file.read.path == "secret.txt""#),
        ("ask", r#"file.read.path == "secret.txt""#),
        ("block", "has(file.read.path)"),
        ("block", r#"file.read.content.contains("key")"#),
        ("block", r#"file.write.path == "a" || file.read.path == "a""#),
        (
            "block",
            r#"file.valid == "true" && (http.host == "a" || file.read.ext == "pem")"#,
        ),
    ] {
        let rules = access_rule(action, condition);
        let draft: EnvironmentDraft = toml::from_str(&format!("name='development'\n{rules}")).unwrap();
        let error = draft.validate().unwrap_err();
        assert!(
            error.contains("\"network\"") && error.contains("reads a file"),
            "{error}"
        );

        // A revision saved before the check still loads, and its draft is refused.
        let saved = EnvironmentDocument::from_toml(&format!("{BASE}{rules}")).unwrap();
        assert!(saved.draft_from_toml(&saved.to_toml().unwrap()).unwrap_err() == error);
    }
}

#[test]
fn a_draft_keeps_file_rules_that_capsem_can_honor() {
    let draft = |rules: &str| toml::from_str::<EnvironmentDraft>(&format!("name='development'\n{rules}")).unwrap();
    for (action, condition) in [
        ("allow", r#"file.read.path == "secret.txt""#),
        ("block", r#"file.write.path == "secret.txt""#),
        ("ask", r#"file.import.path == "secret.txt""#),
        ("block", r#"http.body.contains("file.read.path")"#),
    ] {
        draft(&access_rule(action, condition)).validate().unwrap();
    }
    let (access, detection) = RULES.split_once("[detection").unwrap();
    let detection = detection.replace("http.host == \"approved.example\"", r#"file.read.path == "secret.txt""#);
    draft(&format!("{access}[detection{detection}")).validate().unwrap();
}
