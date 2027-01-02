//! What the writer stores for a security rule match, ask and decision.
//!
//! The row is the queryable half: rule id, action, detection level, the
//! columns every projection filters on. A rule match's forensic payload is the
//! other half and lives in the session archive, so the roundtrip is preserved
//! only if both come back.

use super::*;

fn decoded_security_payload(body: &crate::StoredBody) -> serde_json::Value {
    assert_eq!(
        body.content_type.as_deref(),
        Some("application/vnd.capsem.security+msgpack")
    );
    let event = capsem_proto::forensic::SecurityForensicEvent::decode(&body.bytes).unwrap();
    serde_json::from_str(&event.to_json().unwrap()).unwrap()
}

#[test]
fn rows_share_an_encoding_only_when_text_and_type_are_the_same() {
    use std::rc::Rc;
    let mut last = super::event_rows::LastSecurityPayload::default();
    let first = last.encode(r#"{"action_trace":["a"]}"#, "http.request");
    let same = last.encode(r#"{"action_trace":["a"]}"#, "http.request");
    assert!(
        Rc::ptr_eq(&first.bytes, &same.bytes),
        "the next row of the event reuses it"
    );

    for (text, kind, expected) in [
        (r#"{"action_trace":["a"]}"#, "dns.request", "dns.request"),
        (r#"{"action_trace":["b"]}"#, "dns.request", "dns.request"),
        (r#"{"action_trace":["a"]}"#, "http.request", "http.request"),
    ] {
        let payload = last.encode(text, kind);
        let stored = capsem_proto::forensic::SecurityForensicEvent::decode(&payload.bytes).unwrap();
        assert_eq!(stored.event_type, expected);
        assert_eq!(
            serde_json::json!({ "action_trace": stored.action_trace }).to_string(),
            text
        );
    }
    let broken = last.encode("not json", "http.request");
    assert_eq!(
        &*broken.bytes, b"not json",
        "evidence that does not parse is kept as it came"
    );
}

#[tokio::test]
async fn security_rule_event_roundtrip_preserves_forensic_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("security-rule.db");
    let writer = DbWriter::open(&db_path, 64).unwrap();

    writer
        .write(WriteOp::SecurityRuleEvent(crate::events::SecurityRuleEvent {
            timestamp_unix_ms: 1_789_000_000_000,
            event_id: "abcdef123456".into(),
            event_type: "model.call".into(),
            rule_id: "openai_api_block".into(),
            rule_action: crate::events::SecurityRuleAction::Block,
            detection_level: crate::events::SecurityDetectionLevel::Critical,
            rule_json: r#"{"name":"openai_api_block","match":"model.provider == \"openai\""}"#.into(),
            event_json: r#"{"common":{"event_type":"model.call"},"model":{"provider":"openai"}}"#.into(),
            trace_id: Some("trace_abc".into()),
            turn_id: Some("turn_abc".into()),
            credential_ref: Some(crate::events::credential_reference("openai", "sk-test")),
        }))
        .await;
    writer.flush().await;
    drop(writer);

    let reader = crate::reader::DbReader::open(&db_path).unwrap();
    let events = reader.recent_security_rule_events(10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_id, "abcdef123456");
    assert_eq!(events[0].event_type, "model.call");
    assert_eq!(events[0].rule_id, "openai_api_block");
    assert_eq!(events[0].rule_action, crate::events::SecurityRuleAction::Block);
    assert_eq!(
        events[0].detection_level,
        crate::events::SecurityDetectionLevel::Critical
    );
    assert!(events[0].rule_json.contains("openai_api_block"));
    assert_eq!(events[0].trace_id.as_deref(), Some("trace_abc"));
    assert_eq!(events[0].turn_id.as_deref(), Some("turn_abc"));
    assert!(events[0]
        .credential_ref
        .as_deref()
        .is_some_and(crate::events::is_credential_reference));

    // The forensic payload is not in the row any more; it is this event's one
    // body, and the roundtrip holds only if it reads back whole.
    let payload = crate::DbHandle::open_external_reader(&db_path)
        .unwrap()
        .read_body("abcdef123456", "security_rule_events", crate::BodyDirection::Payload)
        .await
        .unwrap()
        .expect("the matched event payload is archived");
    let event = decoded_security_payload(&payload);
    assert_eq!(event["event_type"], "model.call");
    assert_eq!(event["common"]["event_type"], "model.call");
    assert_eq!(event["model"]["provider"], "openai");
    assert!(event.get("credential_ref").is_none());
}

#[tokio::test]
async fn repeated_rule_matches_store_one_snapshot_and_count_every_occurrence() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("repeated-rules.db");
    let mut writer = DbWriter::open(&db_path, 64).unwrap();
    let rule_json = r#"{"name":"default_dns","match":"dns.qname != ''"}"#;
    for (timestamp, event_id, action) in [
        (100, "000000000001", crate::events::SecurityRuleAction::Allow),
        (130, "000000000002", crate::events::SecurityRuleAction::Allow),
        (140, "000000000003", crate::events::SecurityRuleAction::Block),
    ] {
        writer
            .write(WriteOp::SecurityRuleEvent(
                crate::events::SecurityRuleEvent::new(
                    timestamp,
                    event_id,
                    "dns.query",
                    "profiles.rules.default_dns",
                    rule_json,
                    r#"{"dns":{"qname":"example.test"}}"#,
                )
                .with_rule_action(action),
            ))
            .await;
        if event_id == "000000000001" {
            writer.flush().await;
            drop(writer);
            writer = DbWriter::open(&db_path, 64).unwrap();
        }
    }
    writer.flush().await;
    drop(writer);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let runs = conn
        .prepare(
            "SELECT rule_action, count, first_timestamp_unix_ms, last_timestamp_unix_ms, rule_json
             FROM security_rule_runs ORDER BY rule_action",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        runs,
        vec![
            ("allow".into(), 2, 100, 130, rule_json.into()),
            ("block".into(), 1, 140, 140, rule_json.into())
        ]
    );
    let repeated_json_bytes: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(LENGTH(rule_json)), 0) FROM security_rule_events",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        repeated_json_bytes, 0,
        "rule snapshots belong to counted runs, not every occurrence"
    );
    drop(conn);

    let rows = crate::reader::DbReader::open(&db_path)
        .unwrap()
        .recent_security_rule_events(10)
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter().map(|row| row.event_id.as_str()).collect::<Vec<_>>(),
        ["000000000003", "000000000002", "000000000001"]
    );
    assert!(rows.iter().all(|row| row.rule_json == rule_json));
}

#[tokio::test]
async fn security_ask_event_roundtrip_preserves_lifecycle_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("security-ask.db");
    let writer = DbWriter::open(&db_path, 64).unwrap();
    let pending = crate::events::SecurityAskEvent::pending(crate::events::SecurityAskPending {
        timestamp_unix_ms: 1_789_000_000_000,
        ask_id: "abcdef123456".to_string(),
        event_id: "111111abcdef".to_string(),
        event_type: "http.request".to_string(),
        rule_id: "profiles.rules.ask_openai".to_string(),
        rule_name: "ask_openai".to_string(),
        rule_json: r#"{"name":"ask_openai"}"#.to_string(),
        event_json: r#"{"http":{"host":"api.openai.com"}}"#.to_string(),
    })
    .with_trace_id("trace_ask");
    let approved = pending
        .clone()
        .with_status(crate::events::SecurityAskStatus::Approved)
        .with_resolver("tester")
        .with_reason("approved");

    writer.write(WriteOp::SecurityAskEvent(pending.clone())).await;
    writer.write(WriteOp::SecurityAskEvent(approved)).await;
    drop(writer);

    let reader = crate::reader::DbReader::open(&db_path).unwrap();
    let rows = reader.recent_security_ask_events(10).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].status, crate::events::SecurityAskStatus::Approved);
    assert_eq!(rows[0].resolver.as_deref(), Some("tester"));
    assert_eq!(rows[1].status, crate::events::SecurityAskStatus::Pending);
    assert_eq!(rows[1].event_id, "111111abcdef");
    assert_eq!(rows[1].rule_id, "profiles.rules.ask_openai");
    let latest = reader.latest_security_ask_event("abcdef123456").unwrap().unwrap();
    assert_eq!(latest.status, crate::events::SecurityAskStatus::Approved);

    // The asked-about event is archived beside the lifecycle rows, once: the
    // pending row and its resolution name the same event and carry the same
    // bytes, and the index holds one body per (event, table, direction).
    let db = crate::DbHandle::open_external_reader(&db_path).unwrap();
    let payload = db
        .read_body("111111abcdef", "security_ask_events", crate::BodyDirection::Payload)
        .await
        .unwrap()
        .expect("the asked-about event is archived");
    let event = decoded_security_payload(&payload);
    assert_eq!(event["event_type"], "http.request");
    assert_eq!(event["http"]["host"], "api.openai.com");
    let bodies = db.read_bodies("111111abcdef").await.unwrap();
    assert_eq!(bodies.len(), 1, "two lifecycle rows of one ask index one body, not two");
}

#[tokio::test]
async fn security_decision_event_roundtrip_preserves_explicit_transition() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("security-decision.db");
    let writer = DbWriter::open(&db_path, 64).unwrap();

    writer
        .write(WriteOp::SecurityDecisionEvent(crate::events::SecurityDecisionEvent {
            timestamp_unix_ms: 1_789_000_000_000,
            event_id: "abcdef123456".into(),
            event_type: "file.import".into(),
            stage: crate::events::SecurityDecisionStage::Rewrite,
            actor: "dummy_pre_eicar".into(),
            rule_id: Some("profiles.rules.scan_eicar".into()),
            plugin_id: Some("dummy_pre_eicar".into()),
            previous_decision: crate::events::SecurityDecision::Allow,
            requested_decision: crate::events::SecurityDecision::Block,
            effective_decision: crate::events::SecurityDecision::Block,
            reason: Some("EICAR test seed observed".into()),
            event_json: r#"{"file":{"import":{"name":"eicar.txt"}}}"#.into(),
            trace_id: Some("trace_eicar".into()),
            turn_id: Some("turn_eicar".into()),
            credential_ref: Some(crate::events::credential_reference("github", "ghp-test")),
        }))
        .await;
    drop(writer);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let row: (String, String, String, String, String, String, String, String, String) = conn
        .query_row(
            "SELECT COALESCE(event.stage, run.stage), COALESCE(event.actor, run.actor),
                    COALESCE(event.previous_decision, run.previous_decision),
                    COALESCE(event.requested_decision, run.requested_decision),
                    COALESCE(event.effective_decision, run.effective_decision),
                    COALESCE(event.reason, run.reason), event.trace_id, event.turn_id, event.credential_ref
             FROM security_decision_events AS event
             LEFT JOIN security_decision_runs AS run ON run.id = event.run_id
             WHERE event.event_id = 'abcdef123456'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        row,
        (
            "rewrite".into(),
            "dummy_pre_eicar".into(),
            "allow".into(),
            "block".into(),
            "block".into(),
            "EICAR test seed observed".into(),
            "trace_eicar".into(),
            "turn_eicar".into(),
            crate::events::credential_reference("github", "ghp-test"),
        )
    );
    drop(conn);

    // The transition's row keeps what projections filter on; the event it was
    // made about is archived, and the roundtrip holds only if it reads back.
    let payload = crate::DbHandle::open_external_reader(&db_path)
        .unwrap()
        .read_body(
            "abcdef123456",
            "security_decision_events",
            crate::BodyDirection::Payload,
        )
        .await
        .unwrap()
        .expect("the decided-about event is archived");
    let event = decoded_security_payload(&payload);
    assert_eq!(event["event_type"], "file.import");
    assert_eq!(event["file"]["import"]["name"], "eicar.txt");
    assert_eq!(payload.source_table, "security_decision_events");
}

#[tokio::test]
async fn repeated_decisions_share_a_counted_snapshot_without_losing_occurrences() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("decision-runs.db");
    let writer = DbWriter::open(&db_path, 16).unwrap();
    for (timestamp, event_id, decision, reason) in [
        (100, "000000000001", crate::events::SecurityDecision::Allow, None),
        (120, "000000000002", crate::events::SecurityDecision::Allow, None),
        (130, "000000000003", crate::events::SecurityDecision::Block, None),
        (140, "000000000004", crate::events::SecurityDecision::Allow, Some("")),
    ] {
        writer
            .write(WriteOp::SecurityDecisionEvent(crate::events::SecurityDecisionEvent {
                timestamp_unix_ms: timestamp,
                event_id: event_id.into(),
                event_type: "dns.query".into(),
                stage: crate::events::SecurityDecisionStage::Rule,
                actor: "profiles.rules.dns".into(),
                rule_id: Some("profiles.rules.dns".into()),
                plugin_id: None,
                previous_decision: crate::events::SecurityDecision::Allow,
                requested_decision: decision,
                effective_decision: decision,
                reason: reason.map(str::to_owned),
                event_json: r#"{"dns":{"qname":"example.org"}}"#.into(),
                trace_id: None,
                turn_id: None,
                credential_ref: None,
            }))
            .await;
        if timestamp == 100 {
            writer.flush().await;
        }
    }
    drop(writer);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let runs: Vec<(i64, i64, i64)> = conn
        .prepare(
            "SELECT count, first_timestamp_unix_ms, last_timestamp_unix_ms FROM security_decision_runs ORDER BY first_timestamp_unix_ms",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(runs, vec![(2, 100, 120), (1, 130, 130), (1, 140, 140)]);
    let occurrences: Vec<(String, i64, Option<String>, i64)> = conn
        .prepare("SELECT event_id, timestamp_unix_ms, actor, run_id FROM security_decision_events ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(occurrences.len(), 4);
    assert_eq!(occurrences[0].0, "000000000001");
    assert_eq!(occurrences[1].0, "000000000002");
    assert_eq!(occurrences[0].3, occurrences[1].3);
    assert_ne!(occurrences[1].3, occurrences[2].3);
    assert!(occurrences.iter().all(|row| row.2.is_none()));
}

#[tokio::test]
async fn security_rule_counters_are_committed_with_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("security-rule-stats.db");
    let writer = DbWriter::open(&db_path, 64).unwrap();

    for (idx, action, level) in [
        (
            1,
            crate::events::SecurityRuleAction::Block,
            crate::events::SecurityDetectionLevel::Critical,
        ),
        (
            2,
            crate::events::SecurityRuleAction::Block,
            crate::events::SecurityDetectionLevel::Critical,
        ),
        (
            3,
            crate::events::SecurityRuleAction::Allow,
            crate::events::SecurityDetectionLevel::None,
        ),
    ] {
        writer
            .write(WriteOp::SecurityRuleEvent(crate::events::SecurityRuleEvent {
                timestamp_unix_ms: 1_789_000_000_000 + idx,
                event_id: format!("{idx:012x}"),
                event_type: if idx == 3 {
                    "http.request".into()
                } else {
                    "model.call".into()
                },
                rule_id: if idx == 3 {
                    "github_api_allow".into()
                } else {
                    "openai_api_block".into()
                },
                rule_action: action,
                detection_level: level,
                rule_json: "{}".into(),
                event_json: "{}".into(),
                trace_id: None,
                turn_id: None,
                credential_ref: None,
            }))
            .await;
    }
    drop(writer);

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let security = crate::counters::load(&conn).unwrap().security;
    assert_eq!(security.matches, 3);
    assert_eq!(security.by_action.get("block"), Some(&2));
    assert_eq!(security.by_event_type.get("model.call"), Some(&2));
    assert_eq!(security.by_level.get("none"), Some(&1));
    let block = &security.by_rule["openai_api_block"]["block"]["critical"];
    assert_eq!(block.count, 2);
    assert_eq!(block.latest_event_id, "000000000002");
    assert_eq!(block.latest_timestamp_unix_ms, 1_789_000_000_002);

    // The run rows the two matches were folded into agree with the snapshot.
    let run_total: i64 = conn
        .query_row(
            "SELECT SUM(count) FROM security_rule_runs WHERE rule_id = 'openai_api_block'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(run_total, 2);
}
