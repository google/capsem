//! Durable configuration reviews outlive a live security ask and end once.
use super::*;
use crate::{
    environment_launch::EnvironmentBinding,
    tests::{insert_fake_instance_with_session_dir, OperatorRequestExt, SETTINGS_ENV_LOCK},
};
use capsem_logger::events::environment::request::{EnvironmentRequestPayload, PreparedEnvironmentRequest};
use serde_json::{json, Value};

const SEVEN_DAYS_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// A running sandbox and an agent allowed to propose for it.
pub(super) fn sandbox(state: &crate::ServiceState) -> String {
    let session = id(3);
    insert_fake_instance_with_session_dir(state, &session, std::process::id(), state.run_dir.join(&session));
    let mut binding = EnvironmentBinding::starting(
        capsem_logger::events::EnvironmentRevisionParent {
            environment_id: id(1),
            revision_id: id(2),
        },
        "acknowledged".into(),
    );
    binding.acknowledged = true;
    let generation = {
        let mut instances = state.instances.lock().unwrap();
        let instance = instances.get_mut(&session).unwrap();
        instance.environment = Some(binding);
        let generation = instance.generation.to_string();
        drop(instances);
        generation
    };
    delegate_sessions(
        state,
        capsem_api::AgentOperation::Propose,
        vec![],
        vec![capsem_api::AgentSessionScope::new(session, generation).unwrap()],
    )
    .1
}

async fn ask(app: &axum::Router, bearer: &str) -> Value {
    let binding =
        json!({"origin": "https://lifetime.example", "placement": {"kind": "header", "name": "authorization"}});
    let request = axum::http::Request::post(format!("/vms/{}/credentials/request", id(3)))
        .header("authorization", bearer)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(json!({"binding": binding}).to_string()))
        .unwrap();
    let response = app.clone().operator_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024).await.unwrap();
    serde_json::from_slice::<Value>(&bytes).unwrap()["request"].clone()
}

#[tokio::test]
async fn a_finished_credential_review_does_not_block_a_fresh_request() {
    let _settings = SETTINGS_ENV_LOCK.lock().await;
    let state = make_test_state();
    seed(&state).await;
    let bearer = sandbox(&state);
    let app = crate::router_runtime::build_service_router(state.clone());

    let first = ask(&app, &bearer).await;
    assert_eq!(first["decision"], "pending");
    assert_eq!(ask(&app, &bearer).await, first, "a waiting review is reused");
    let saved = state
        .host_ledger
        .environment_request_snapshot(first["request_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap()
        .record;
    assert_eq!(saved.expires_at_unix_ms - saved.timestamp_unix_ms, SEVEN_DAYS_MS);

    let (status, body) = route_request(
        app.clone(),
        Method::POST,
        &format!("/requests/{}/resolve", saved.request_id),
        Some(json!({"observed_revision": first["observed_revision"], "decision": "deny", "reason": "not now"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second = ask(&app, &bearer).await;
    assert_eq!(second["decision"], "pending");
    assert_ne!(second["request_id"], first["request_id"]);

    // A review whose deadline passed while nobody was looking is also finished.
    let second = state
        .host_ledger
        .environment_request_snapshot(second["request_id"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    let EnvironmentRequestPayload::Change { specification } = *second.payload else {
        panic!("a credential review proposes an environment change");
    };
    state
        .host_ledger
        .write(capsem_logger::WriteOp::PrepareEnvironmentRequest(
            PreparedEnvironmentRequest {
                request_id: id(720),
                environment_id: id(1),
                base_revision_id: Some(id(2)),
                requester: second.record.requester,
                timestamp_unix_ms: 1,
                expires_at_unix_ms: 2,
                actor: second.record.actor,
                reason: second.record.reason,
                payload_event_id: "abcdef012347".into(),
                payload: Box::new(EnvironmentRequestPayload::Change { specification }),
            },
        ))
        .await
        .unwrap();
    state.host_ledger.flush().await.unwrap();
    let pending = state.instances.lock().unwrap()[&id(3)].pending_credentials[0].clone();
    *pending.review_id.lock().await = Some(id(720));
    let third = ask(&app, &bearer).await;
    assert_eq!(third["decision"], "pending");
    assert_ne!(third["request_id"], id(720));
    let expired = state
        .host_ledger
        .environment_request_snapshot(&id(720))
        .await
        .unwrap()
        .unwrap()
        .record;
    assert_eq!(
        expired.state,
        capsem_logger::events::environment::request::EnvironmentRequestState::Expired
    );
}
