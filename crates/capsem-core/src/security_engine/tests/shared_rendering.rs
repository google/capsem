//! Every row of one event carries the same projection, rendered once per
//! decision it records, and each row still archives exactly its own bytes.

use super::*;
use crate::security_engine::forensics::{security_event_forensic_json, RENDERED};
use capsem_proto::forensic::SecurityForensicEvent;

const MATCHING_RULES: usize = 3;

fn rules(action: &str) -> SecurityRuleSet {
    security_rule_set(&format!(
        r#"
[profiles.rules.decides]
name = "decides"
action = "{action}"
match = 'http.host == "rows.example"'

[profiles.rules.notes_method]
name = "notes_method"
action = "allow"
detection_level = "low"
match = 'http.method == "POST"'

[profiles.rules.notes_path]
name = "notes_path"
action = "allow"
match = 'http.path == "/v1"'
"#
    ))
}

fn event() -> SecurityEvent {
    SecurityEvent::new(RuntimeSecurityEventType::HttpRequest)
        .with_trace_id("trace-rows")
        .with_http(HttpSecurityEvent {
            host: Some("rows.example".into()),
            method: Some("POST".into()),
            path: Some("/v1".into()),
            body: Some("body ".repeat(1000)),
            ..Default::default()
        })
}

fn archived(event: &SecurityEvent) -> Vec<u8> {
    let json = security_event_forensic_json(event).to_string();
    SecurityForensicEvent::from_json(&json, "http.request")
        .unwrap()
        .encode()
        .unwrap()
}

/// The decision row holds the event as it stood before the decision; the rule
/// rows and the pending ask hold it with the decision made.
async fn rows_hold_their_own_state(action: &str, blocking: bool, renders: usize) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.db");
    let writer = DbWriter::open(&path, 16).unwrap();
    let (rules, event, id) = (rules(action), event(), SecurityEventId::new_uuid4());
    let kind = RuntimeSecurityEventType::HttpRequest;
    RENDERED.set(0);
    let emission = if blocking {
        emit_matching_security_rules_with_decision_blocking(&writer, id.clone(), kind, &rules, &event, 1).unwrap()
    } else {
        emit_matching_security_rules_with_decision(&writer, id.clone(), kind, &rules, &event, 1)
            .await
            .unwrap()
    };
    let rendered = RENDERED.get();
    writer.shutdown_blocking();

    let decided = emission.event;
    let mut undecided = decided.clone();
    undecided.decision = event.decision.clone();
    assert_eq!(emission.emitted, MATCHING_RULES);
    let text = security_event_forensic_json(&decided).to_string();
    assert!(emission.rule_events.iter().all(|row| row.event_json == text));

    let handle = capsem_logger::DbHandle::open_external_reader(&path).unwrap();
    let mut tables = vec![
        ("security_decision_events", &undecided),
        ("security_rule_events", &decided),
    ];
    if action == "ask" {
        tables.push(("security_ask_events", &decided));
    }
    for (table, expected) in tables {
        let body = handle
            .read_body(id.as_str(), table, capsem_logger::BodyDirection::Payload)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("{table} archives its payload"));
        assert_eq!(body.bytes, archived(expected), "{table} after {action}");
    }
    let rows = capsem_logger::DbReader::open(&path)
        .unwrap()
        .recent_security_rule_events(10)
        .unwrap();
    assert_eq!(rows.len(), MATCHING_RULES);
    assert_eq!(rendered, renders, "renderings of one {action} event");
}

#[tokio::test]
async fn an_allowed_event_is_rendered_once() {
    rows_hold_their_own_state("allow", false, 1).await;
    rows_hold_their_own_state("allow", true, 1).await;
}

#[tokio::test]
async fn a_blocked_event_is_rendered_before_and_after_the_decision() {
    rows_hold_their_own_state("block", false, 2).await;
    rows_hold_their_own_state("block", true, 2).await;
}

#[tokio::test]
async fn a_pending_ask_shares_the_rendering_of_its_rule_rows() {
    rows_hold_their_own_state("ask", false, 2).await;
    rows_hold_their_own_state("ask", true, 2).await;
}
