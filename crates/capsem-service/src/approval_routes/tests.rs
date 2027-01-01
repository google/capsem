//! How a stored request reads once nobody waits for it any more.
use super::*;
use capsem_logger::{SecurityAskRecord, SecurityAskStatus, SecurityAskView};

fn unresolved(age_ms: i64) -> SecurityAskView {
    let created = now_unix_ms() - age_ms;
    SecurityAskView {
        event: SecurityAskRecord {
            timestamp_unix_ms: created,
            ask_id: "0123456789ab".into(),
            event_id: "0123456789ac".into(),
            event_type: "http.request".into(),
            rule_id: "test.ask".into(),
            rule_name: "Ask".into(),
            status: SecurityAskStatus::Pending,
            rule_json: "{}".into(),
            resolver: None,
            reason: None,
            trace_id: None,
        },
        created_at_unix_ms: created,
    }
}

#[test]
fn an_unresolved_request_past_its_limit_expired_and_an_earlier_one_was_cancelled() {
    let limit = (capsem_proto::APPROVAL_TIMEOUT_SECONDS * 1000) as i64;
    assert_eq!(request(unresolved(limit), None).status, api::SecurityAskStatus::Expired);
    assert_eq!(
        request(unresolved(limit / 2), None).status,
        api::SecurityAskStatus::Cancelled
    );
}
