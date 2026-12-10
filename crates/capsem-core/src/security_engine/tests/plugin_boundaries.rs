use super::*;

/// The rule action a boundary fixture compiles, paired with the plugin policy
/// applied over it. Both stages feed the same escalate-only decision state, so
/// the matrix below is the contract for how the two combine.
fn boundary_enforcement_for(
    rule_action: &str,
    plugin_id: &str,
    mode: SecurityPluginMode,
    content: &str,
) -> SecurityEnforcementAction {
    let profile = SecurityRuleProfile::parse_toml(&format!(
        r#"
[default.file]
name = "file"
action = "{rule_action}"
priority = "default"
match = "has(file.export.path)"
"#
    ))
    .expect("profile parses");
    let rules = SecurityRuleSet::compile_profile(&profile, SecurityRuleSource::BuiltinDefault).expect("rules compile");
    let mut plugin_policy = BTreeMap::new();
    plugin_policy.insert(
        plugin_id.to_string(),
        SecurityPluginConfig {
            mode,
            detection_level: crate::net::policy_config::DetectionLevel::High,
            content: Default::default(),
        },
    );
    let event = SecurityEvent::new(RuntimeSecurityEventType::FileExport).with_file(FileSecurityEvent {
        export_path: Some("/workspace/x.txt".to_string()),
        export_content: Some(content.to_string()),
        ..Default::default()
    });

    evaluate_security_boundary(&rules, plugin_policy, event)
        .expect("boundary evaluates")
        .enforcement
        .action
}

#[test]
fn plugin_modes_escalate_the_boundary_decision_at_both_stages() {
    use SecurityEnforcementAction::{Allow, Ask, Block};
    use SecurityPluginMode as Mode;

    // (rule action, plugin, mode, content, expected enforcement)
    let matrix = [
        // A postprocess plugin used to be read for `block` only, so `ask` was
        // silently downgraded to `allow`.
        ("allow", "dummy_post_allow", Mode::Ask, "plain", Ask),
        ("allow", "dummy_post_allow", Mode::Block, "plain", Block),
        ("allow", "dummy_post_allow", Mode::Allow, "plain", Allow),
        ("allow", "dummy_post_allow", Mode::Rewrite, "plain", Allow),
        // A preprocess plugin has always been read for both.
        ("allow", "dummy_pre_eicar", Mode::Ask, "EICAR", Ask),
        ("allow", "dummy_pre_eicar", Mode::Block, "EICAR", Block),
        ("allow", "dummy_pre_eicar", Mode::Allow, "EICAR", Allow),
        // A plugin that does not apply leaves the rule verdict alone.
        ("allow", "dummy_pre_eicar", Mode::Block, "plain", Allow),
        ("allow", "dummy_pre_eicar", Mode::Ask, "plain", Allow),
        // Escalate-only: no plugin mode can talk a stricter rule down.
        ("block", "dummy_post_allow", Mode::Allow, "plain", Block),
        ("block", "dummy_post_allow", Mode::Ask, "plain", Block),
        ("block", "dummy_pre_eicar", Mode::Allow, "EICAR", Block),
        ("ask", "dummy_post_allow", Mode::Allow, "plain", Ask),
        ("ask", "dummy_post_allow", Mode::Block, "plain", Block),
        // A disabled plugin never runs, whatever the stage.
        ("allow", "dummy_post_allow", Mode::Disable, "plain", Allow),
        ("allow", "dummy_pre_eicar", Mode::Disable, "EICAR", Allow),
    ];

    for (rule_action, plugin_id, mode, content, expected) in matrix {
        let actual = boundary_enforcement_for(rule_action, plugin_id, mode, content);
        assert_eq!(
            actual,
            expected,
            "rule '{rule_action}' with plugin '{plugin_id}' in '{}' mode over {content:?} \
             must enforce {expected:?}, got {actual:?}",
            mode.as_str()
        );
    }
}

#[test]
fn postprocess_plugin_ask_is_recorded_on_the_event_and_the_decision() {
    let profile = SecurityRuleProfile::parse_toml(
        r#"
[default.file]
name = "file"
action = "allow"
priority = "default"
match = "has(file.export.path)"
"#,
    )
    .expect("profile parses");
    let rules = SecurityRuleSet::compile_profile(&profile, SecurityRuleSource::BuiltinDefault).expect("rules compile");
    let mut plugin_policy = BTreeMap::new();
    plugin_policy.insert(
        "dummy_post_allow".to_string(),
        SecurityPluginConfig {
            mode: SecurityPluginMode::Ask,
            detection_level: crate::net::policy_config::DetectionLevel::High,
            content: Default::default(),
        },
    );
    let event = SecurityEvent::new(RuntimeSecurityEventType::FileExport).with_file(FileSecurityEvent {
        export_path: Some("/workspace/x.txt".to_string()),
        ..Default::default()
    });

    let evaluation = evaluate_security_boundary(&rules, plugin_policy, event).expect("boundary evaluates");

    assert_eq!(
        evaluation.enforcement.action,
        SecurityEnforcementAction::Ask,
        "enforcement must agree with the decision state the plugin produced"
    );
    assert_eq!(evaluation.event.decision.effective, SecurityDecisionKind::Ask);
    let detection = evaluation
        .event
        .detections
        .iter()
        .find(|detection| detection.plugin_id.as_deref() == Some("dummy_post_allow"))
        .expect("the asking plugin records a detection");
    assert_eq!(detection.plugin_mode, Some(SecurityPluginMode::Ask));
    assert_eq!(detection.source, SecurityDetectionSource::Plugin);
}

fn exec_boundary_rules(action: &str) -> SecurityRuleSet {
    let profile = SecurityRuleProfile::parse_toml(&format!(
        r#"
[profiles.rules.guard_curl]
name = "guard_curl"
action = "{action}"
priority = 10
detection_level = "high"
reason = "curl is not allowed in this profile"
match = 'process.command.contains("curl")'

[default.process]
name = "process"
action = "allow"
priority = "default"
match = "has(process.exec.path) || has(process.command) || has(process.exec.id)"
"#
    ))
    .expect("profile parses");
    SecurityRuleSet::compile_profile(&profile, SecurityRuleSource::User).expect("rules compile")
}

fn exec_event(exec_id: u64, command: &str) -> ExecEvent {
    ExecEvent {
        event_id: None,
        timestamp: SystemTime::now(),
        exec_id,
        command: command.to_string(),
        source: "api".to_string(),
        target: capsem_proto::ipc::ExecTarget::Vm,
        trace_id: Some("trace_exec".to_string()),
        process_name: None,
        credential_ref: None,
    }
}

#[tokio::test]
async fn process_exec_boundary_blocks_before_the_command_is_dispatched() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("session.db");
    let writer = capsem_logger::DbWriter::open(&db_path, 32).unwrap();
    let rules = exec_boundary_rules("block");

    let emission = emit_process_exec_security_boundary(
        &writer,
        &rules,
        BTreeMap::new(),
        exec_event(7, "curl https://evil.test"),
    )
    .await
    .expect("boundary evaluates")
    .expect("boundary writes a primary row");

    assert_eq!(
        emission.enforcement.action,
        SecurityEnforcementAction::Block,
        "a blocking process rule must produce a blocking decision, not just a ledger row"
    );
    assert_eq!(
        emission.enforcement.rule_id.as_deref(),
        Some("profiles.rules.guard_curl")
    );
    assert_eq!(
        emission.enforcement.reason.as_deref(),
        Some("curl is not allowed in this profile"),
        "the caller needs the rule's reason to tell the user why"
    );

    writer.flush().await;
    writer.shutdown_blocking();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let exec_rows: i64 = conn
        .query_row("SELECT count(*) FROM exec_events", [], |row| row.get(0))
        .unwrap();
    let blocked: i64 = conn
        .query_row(
            "SELECT count(*) FROM security_rule_events WHERE rule_action = 'block'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(exec_rows, 1, "the attempt is still on the record");
    assert_eq!(blocked, 1, "and so is the rule that refused it");
}

#[tokio::test]
async fn process_exec_boundary_allows_an_unmatched_command_and_carries_its_event_id() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("session.db");
    let writer = capsem_logger::DbWriter::open(&db_path, 32).unwrap();
    let rules = exec_boundary_rules("block");

    let emission = emit_process_exec_security_boundary(&writer, &rules, BTreeMap::new(), exec_event(8, "echo hello"))
        .await
        .expect("boundary evaluates")
        .expect("boundary writes a primary row");

    assert_eq!(emission.enforcement.action, SecurityEnforcementAction::Allow);

    writer.flush().await;
    writer.shutdown_blocking();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let logged_id: String = conn
        .query_row("SELECT event_id FROM exec_events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        logged_id,
        emission.event_id.as_str(),
        "the emission must name the exec row so the completion can correlate to it"
    );
}

#[tokio::test]
async fn process_exec_boundary_asks_when_the_rule_asks() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("session.db");
    let writer = capsem_logger::DbWriter::open(&db_path, 32).unwrap();
    let rules = exec_boundary_rules("ask");

    let emission = emit_process_exec_security_boundary(
        &writer,
        &rules,
        BTreeMap::new(),
        exec_event(9, "curl https://evil.test"),
    )
    .await
    .expect("boundary evaluates")
    .expect("boundary writes a primary row");

    assert_eq!(emission.enforcement.action, SecurityEnforcementAction::Ask);
    assert!(
        emission.enforcement.ask_id.is_some(),
        "an asking exec boundary must leave a pending ask on the ledger"
    );

    writer.flush().await;
    writer.shutdown_blocking();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let pending: i64 = conn
        .query_row(
            "SELECT count(*) FROM security_ask_events WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, 1);
}

#[tokio::test]
async fn process_exec_boundary_honors_a_blocking_plugin() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("session.db");
    let writer = capsem_logger::DbWriter::open(&db_path, 32).unwrap();
    let rules = exec_boundary_rules("allow");
    let mut plugin_policy = BTreeMap::new();
    plugin_policy.insert(
        "dummy_post_allow".to_string(),
        SecurityPluginConfig {
            mode: SecurityPluginMode::Block,
            detection_level: crate::net::policy_config::DetectionLevel::Critical,
            content: Default::default(),
        },
    );

    let emission = emit_process_exec_security_boundary(&writer, &rules, plugin_policy, exec_event(10, "echo hello"))
        .await
        .expect("boundary evaluates")
        .expect("boundary writes a primary row");

    assert_eq!(emission.enforcement.action, SecurityEnforcementAction::Block);
    assert_eq!(
        emission.enforcement.reason.as_deref(),
        Some("process exec blocked by plugin"),
        "the process rail must name itself the way the file rail does"
    );

    writer.flush().await;
    writer.shutdown_blocking();
}

fn allow_everything_file_rules() -> SecurityRuleSet {
    let profile = SecurityRuleProfile::parse_toml(
        r#"
[default.file]
name = "file"
action = "allow"
priority = "default"
match = "has(file.export.path)"
"#,
    )
    .expect("profile parses");
    SecurityRuleSet::compile_profile(&profile, SecurityRuleSource::BuiltinDefault).expect("rules compile")
}

fn blocking_plugin_policy() -> BTreeMap<String, SecurityPluginConfig> {
    let mut policy = BTreeMap::new();
    policy.insert(
        "dummy_post_allow".to_string(),
        SecurityPluginConfig {
            mode: SecurityPluginMode::Block,
            detection_level: crate::net::policy_config::DetectionLevel::Critical,
            content: Default::default(),
        },
    );
    policy
}

fn file_export_event() -> SecurityEvent {
    SecurityEvent::new(RuntimeSecurityEventType::FileExport).with_file(FileSecurityEvent {
        export_path: Some("/workspace/x.txt".to_string()),
        ..Default::default()
    })
}

/// The plugin-aware emitters are the surface a custom plugin will eventually be
/// evaluated through, so a plugin verdict has to reach the caller. They used to
/// return a row count, which made "ran the plugin, ignored what it said" the
/// path of least resistance.
#[tokio::test]
async fn plugin_aware_emitter_returns_the_plugin_verdict() {
    let tmp = tempfile::tempdir().unwrap();
    let writer = capsem_logger::DbWriter::open(&tmp.path().join("session.db"), 32).unwrap();
    let event_id = SecurityEventId::new_uuid4();

    let emission = emit_matching_security_rules_with_plugins(
        &writer,
        event_id.clone(),
        RuntimeSecurityEventType::FileExport,
        &allow_everything_file_rules(),
        blocking_plugin_policy(),
        file_export_event(),
        current_unix_ms(),
    )
    .await
    .expect("emission succeeds");

    assert_eq!(
        emission.enforcement.action,
        SecurityEnforcementAction::Block,
        "a blocking plugin over an allowing rule must come back as a block"
    );
    assert_eq!(
        emission.enforcement.reason.as_deref(),
        Some("file.export blocked by plugin")
    );
    assert_eq!(emission.event_id, event_id);
    writer.shutdown_blocking();
}

#[test]
fn plugin_aware_blocking_emitter_returns_the_plugin_verdict() {
    let tmp = tempfile::tempdir().unwrap();
    let writer = capsem_logger::DbWriter::open(&tmp.path().join("session.db"), 32).unwrap();
    let event_id = SecurityEventId::new_uuid4();

    let emission = emit_matching_security_rules_with_plugins_blocking(
        &writer,
        event_id.clone(),
        RuntimeSecurityEventType::FileExport,
        &allow_everything_file_rules(),
        blocking_plugin_policy(),
        file_export_event(),
        current_unix_ms(),
    )
    .expect("emission succeeds");

    assert_eq!(emission.enforcement.action, SecurityEnforcementAction::Block);
    assert_eq!(emission.event_id, event_id);
    writer.shutdown_blocking();
}

#[tokio::test]
async fn plugin_aware_emitter_leaves_an_allowing_plugin_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let writer = capsem_logger::DbWriter::open(&tmp.path().join("session.db"), 32).unwrap();
    let mut policy = BTreeMap::new();
    policy.insert(
        "dummy_post_allow".to_string(),
        SecurityPluginConfig {
            mode: SecurityPluginMode::Allow,
            detection_level: crate::net::policy_config::DetectionLevel::Informational,
            content: Default::default(),
        },
    );

    let emission = emit_matching_security_rules_with_plugins(
        &writer,
        SecurityEventId::new_uuid4(),
        RuntimeSecurityEventType::FileExport,
        &allow_everything_file_rules(),
        policy,
        file_export_event(),
        current_unix_ms(),
    )
    .await
    .expect("emission succeeds");

    assert_eq!(emission.enforcement.action, SecurityEnforcementAction::Allow);
    assert!(emission.enforcement.reason.is_none());
    writer.shutdown_blocking();
}

#[test]
fn apply_event_decision_to_enforcement_clears_rule_metadata_only_on_escalation() {
    use SecurityDecisionKind as D;
    use SecurityEnforcementAction::{Allow, Ask, Block};

    let (keep, ask_msg, blk_msg) = (
        "rule reason",
        "http.request requires plugin approval",
        "http.request blocked by plugin",
    );
    let cases = [
        (Allow, D::Allow, Allow, false, false, keep),
        (Allow, D::Ask, Ask, true, false, ask_msg),
        (Allow, D::Block, Block, true, true, blk_msg),
        (Ask, D::Allow, Ask, false, false, keep),
        (Ask, D::Ask, Ask, false, false, keep),
        (Ask, D::Block, Block, true, true, blk_msg),
        (Block, D::Allow, Block, false, false, keep),
        (Block, D::Ask, Block, false, false, keep),
        (Block, D::Block, Block, false, false, keep),
    ];

    for (initial, decision, expected_action, escalated, clears_rule, expected_reason) in cases {
        let ask_id = SecurityEventId::new_uuid4();
        let mut enforcement = SecurityEnforcementDecision {
            action: initial,
            rule_id: Some("profiles.rules.example".into()),
            rule_name: Some("example".into()),
            reason: Some(keep.into()),
            ask_id: (matches!(initial, Ask) || (escalated && matches!(initial, Allow))).then(|| ask_id.clone()),
        };
        let mut event = SecurityEvent::new(RuntimeSecurityEventType::HttpRequest);
        event.decision.effective = decision;

        apply_event_decision_to_enforcement(&event, &mut enforcement);

        assert_eq!(enforcement.action, expected_action, "({initial:?}, {decision:?})");
        assert_eq!(enforcement.reason.as_deref(), Some(expected_reason));
        if clears_rule {
            assert!(enforcement.rule_id.is_none() && enforcement.rule_name.is_none());
        } else {
            assert_eq!(enforcement.rule_id.as_deref(), Some("profiles.rules.example"));
            assert_eq!(enforcement.rule_name.as_deref(), Some("example"));
        }
        if escalated {
            assert!(enforcement.ask_id.is_none());
        } else if matches!(initial, Ask) {
            assert_eq!(enforcement.ask_id.as_ref(), Some(&ask_id));
        }
    }
}

#[test]
fn evaluate_security_boundary_clears_rule_metadata_on_plugin_escalation_and_preserves_block_rule() {
    use SecurityEnforcementAction::Block;
    use SecurityPluginMode as Mode;

    let blk = "file.export blocked by plugin";
    let cases = [
        ("allow", "dummy_pre_eicar", Mode::Block, "EICAR", true, blk),
        ("ask", "dummy_post_allow", Mode::Block, "plain", true, blk),
        (
            "block",
            "dummy_post_allow",
            Mode::Block,
            "plain",
            false,
            "rule policy reason",
        ),
    ];

    for (rule_action, plugin_id, mode, content, escalated, expected_reason) in cases {
        let rules = security_rule_set(&format!(
            "[profiles.rules.file_rule]\nname = \"file_rule\"\naction = \"{rule_action}\"\npriority = 10\nreason = \"rule policy reason\"\nmatch = \"has(file.export.path)\"\n"
        ));
        let plugins = BTreeMap::from([(plugin_id.into(), plugin_config(mode, DetectionLevel::High))]);
        let event = SecurityEvent::new(RuntimeSecurityEventType::FileExport).with_file(FileSecurityEvent {
            export_path: Some("/workspace/x.txt".into()),
            export_content: Some(content.into()),
            ..Default::default()
        });
        let evaluation = evaluate_security_boundary(&rules, plugins, event).expect("boundary evaluates");
        assert_eq!(evaluation.enforcement.action, Block);
        assert_eq!(evaluation.enforcement.reason.as_deref(), Some(expected_reason));
        if escalated {
            assert!(evaluation.enforcement.rule_id.is_none() && evaluation.enforcement.rule_name.is_none());
            assert!(evaluation.enforcement.ask_id.is_none());
        } else {
            assert_eq!(
                evaluation.enforcement.rule_id.as_deref(),
                Some("profiles.rules.file_rule")
            );
            assert_eq!(evaluation.enforcement.rule_name.as_deref(), Some("file_rule"));
        }
    }
}

#[tokio::test]
async fn process_exec_boundary_clears_rule_metadata_on_escalation_and_preserves_block_rule() {
    use SecurityEnforcementAction::{Ask, Block};
    use SecurityPluginMode as Mode;

    let tmp = tempfile::tempdir().unwrap();
    let writer = capsem_logger::DbWriter::open(&tmp.path().join("session.db"), 32).unwrap();
    let (blk, ask, keep) = (
        "process exec blocked by plugin",
        "process exec requires plugin approval",
        "curl is not allowed in this profile",
    );
    let cases = [
        (20, "allow", Mode::Block, Block, true, blk),
        (21, "allow", Mode::Ask, Ask, false, ask),
        (22, "ask", Mode::Block, Block, true, blk),
        (23, "block", Mode::Block, Block, false, keep),
    ];

    for (exec_id, rule_action, mode, expected_action, clears_rule, expected_reason) in cases {
        let plugins = BTreeMap::from([("dummy_post_allow".into(), plugin_config(mode, DetectionLevel::Critical))]);
        let emission = emit_process_exec_security_boundary(
            &writer,
            &exec_boundary_rules(rule_action),
            plugins,
            exec_event(exec_id, "curl https://example.test"),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(emission.enforcement.action, expected_action);
        assert_eq!(emission.enforcement.reason.as_deref(), Some(expected_reason));
        assert!(emission.enforcement.ask_id.is_none());
        if clears_rule {
            assert!(emission.enforcement.rule_id.is_none() && emission.enforcement.rule_name.is_none());
        } else {
            assert_eq!(
                emission.enforcement.rule_id.as_deref(),
                Some("profiles.rules.guard_curl")
            );
            assert_eq!(emission.enforcement.rule_name.as_deref(), Some("guard_curl"));
        }
    }
    writer.shutdown_blocking();
}

#[tokio::test]
async fn plugin_allow_to_ask_prompts_in_resolve_proxy_for_http_and_mcp() {
    use crate::security_engine::approval::client::{frame_limit, ApprovalCapability, ApprovalClient};
    use capsem_proto::approval::{ApprovalClientMessage, ApprovalOutcome, ApprovalServerMessage};

    let cases = [
        (
            "allow_proxy",
            "profiles.rules.allow_proxy",
            "http.host == \"proxy.example\"",
            "http.request",
            "http.request requires plugin approval",
            SecurityEvent::new(RuntimeSecurityEventType::HttpRequest).with_http(HttpSecurityEvent {
                host: Some("proxy.example".into()),
                method: Some("GET".into()),
                ..Default::default()
            }),
        ),
        (
            "allow_mcp",
            "profiles.rules.allow_mcp",
            "mcp.method == \"tools/call\"",
            "mcp.tool_call",
            "mcp.tool_call requires plugin approval",
            SecurityEvent::new(RuntimeSecurityEventType::McpToolCall).with_mcp(McpSecurityEvent {
                server_name: Some("local".into()),
                method: Some("tools/call".into()),
                tool_call_name: Some("local__read".into()),
                ..Default::default()
            }),
        ),
    ];

    for (rule_name, rule_id, expr, event_type, expected_reason, event) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("session.db");
        let writer = DbWriter::open(&path, 16).unwrap();
        let rules = security_rule_set(&format!(
            "[profiles.rules.{rule_name}]\nname = \"{rule_name}\"\naction = \"allow\"\nreason = \"Explicitly allowed\"\nmatch = '{expr}'\n"
        ));
        let plugins = BTreeMap::from([(
            "dummy_post_allow".into(),
            plugin_config(SecurityPluginMode::Ask, DetectionLevel::High),
        )]);
        let mut evaluation = evaluate_security_boundary(&rules, plugins, event).expect("boundary evaluates");
        assert_eq!(evaluation.enforcement.action, SecurityEnforcementAction::Ask);
        assert_eq!(evaluation.enforcement.rule_id.as_deref(), Some(rule_id));
        assert_eq!(evaluation.enforcement.rule_name.as_deref(), Some(rule_name));
        assert_eq!(evaluation.enforcement.reason.as_deref(), Some(expected_reason));

        let (worker, service) = std::os::unix::net::UnixStream::pair().unwrap();
        let capability = ApprovalCapability::connected(ApprovalClient::from_stream(worker).unwrap());
        let (sender, receiver) = capsem_foundation::ipc_channel::channel_from_std_with_limit::<
            ApprovalServerMessage,
            ApprovalClientMessage,
        >(service, frame_limit())
        .unwrap();

        let (resolved, prompt) = tokio::join!(
            crate::security_engine::approval::enforcement::resolve_proxy(
                &writer,
                Some(&capability),
                &rules,
                &mut evaluation,
                0,
                None,
                None,
            ),
            async {
                let msg = tokio::time::timeout(std::time::Duration::from_secs(5), receiver.recv())
                    .await
                    .expect("approval prompt should arrive")
                    .expect("approval channel open");
                let ApprovalClientMessage::Begin { request_id, request } = msg else {
                    panic!("expected Begin approval message");
                };
                sender
                    .send(ApprovalServerMessage::Resolved {
                        request_id,
                        outcome: ApprovalOutcome::Approved,
                    })
                    .await
                    .unwrap();
                request
            }
        );

        resolved.expect("plugin-initiated Allow -> Ask must prompt when matched rule is kept");
        assert_eq!(prompt.event_type, event_type);
        assert_eq!(prompt.rule_id, rule_id);
        assert_eq!(prompt.rule_name, rule_name);
        assert_eq!(evaluation.enforcement.action, SecurityEnforcementAction::Allow);
        let ask_id = evaluation.enforcement.ask_id.expect("pending ask id assigned");
        assert_eq!(prompt.ask_id, ask_id.as_str());
        writer.shutdown_blocking();

        let rows = capsem_logger::DbReader::open(&path)
            .unwrap()
            .recent_security_ask_events(10)
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].ask_id, ask_id.as_str());
        assert_eq!(rows[0].rule_id, rule_id);
        assert_eq!(rows[0].status, capsem_logger::SecurityAskStatus::Pending);
    }
}

/// The published field table is what a rule author reads before writing a rule,
/// and the compiler now rejects anything outside it. A table that drifts from
/// the contract sends authors to rules that will not compile -- it listed a
/// `security` root that was never valid and omitted `ip`, `tcp`, and `udp` while
/// a shipped rule used all three.
#[test]
fn published_field_table_matches_the_cel_contract() {
    const POLICY_DOC: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../web/docs/src/content/docs/security/policy.md"
    ));

    let section = POLICY_DOC
        .split("## First-Party Fields")
        .nth(1)
        .expect("policy doc has a First-Party Fields section")
        .split("\n## ")
        .next()
        .expect("section ends at the next heading");

    // Only the Fields column of the table counts. The Root column and the
    // surrounding prose both carry backticks that are not field names.
    let documented = section
        .lines()
        .filter(|line| line.starts_with('|'))
        .filter_map(|line| line.split('|').nth(2))
        .flat_map(|cell| cell.split('`').skip(1).step_by(2))
        .collect::<std::collections::BTreeSet<_>>();
    let contract = SECURITY_EVENT_CEL_FIELDS
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();

    let undocumented = contract.difference(&documented).collect::<Vec<_>>();
    let invented = documented.difference(&contract).collect::<Vec<_>>();

    assert!(
        undocumented.is_empty(),
        "these CEL fields exist but the policy doc does not list them: {undocumented:?}"
    );
    assert!(
        invented.is_empty(),
        "the policy doc advertises fields the compiler rejects: {invented:?}"
    );
}
