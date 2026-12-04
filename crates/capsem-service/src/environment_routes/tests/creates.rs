use super::*;
use capsem_api::{
    requests::{RequestApplicationState, RequestState},
    EnvironmentCreateRequest, EnvironmentMutationResponse,
};

fn intent() -> serde_json::Value {
    serde_json::json!({"request_id": id(100), "specification": {"name": "development", "variables": {"EDITOR": "vim"}}, "reason": "create a blueprint"})
}

#[tokio::test]
async fn operator_creation_http_publishes_and_reconciles_exact_request_identity() {
    let state = make_test_state();
    let app = crate::router_runtime::build_service_router(state.clone());
    let request = intent();
    let (status, body) = route_request(app.clone(), Method::POST, "/environments/create", Some(request.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created: EnvironmentMutationResponse = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(created.decision, RequestState::Approved);
    assert_eq!(created.application, RequestApplicationState::Applied);
    assert!(created.result.is_some());
    let (status, current) = route_request(
        app.clone(),
        Method::GET,
        &format!("/environments/{}/info", created.environment_id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{current}");
    assert_eq!(current["document"]["specification"]["variables"]["EDITOR"], "vim");
    assert_eq!(current["request_id"], id(100));
    let (status, repeated) =
        route_request(app.clone(), Method::POST, "/environments/create", Some(request.clone())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(repeated, body);
    for field in ["reason", "name"] {
        let mut changed = request.clone();
        if field == "reason" {
            changed["reason"] = "changed intent".into();
        } else {
            changed["specification"]["name"] = "changed-intent".into();
        }
        let (status, _) = route_request(app.clone(), Method::POST, "/environments/create", Some(changed)).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    // The durable view remains the same after conflicting retries.
    let current = state.environments.load_current(&created.environment_id).await.unwrap();
    assert_eq!(
        current.document.identity.revision_id,
        created.result.unwrap().revision_id
    );
}

#[tokio::test]
async fn creation_rejects_authority_labels_targets_and_caller_pins() {
    let app = crate::router_runtime::build_service_router(make_test_state());
    let mut cases = Vec::new();
    let mut actor = intent();
    actor["actor"] = "operator".into();
    cases.push(actor);
    let mut target = intent();
    target["requesting_sandbox"] = serde_json::json!({"session_id":id(3),"generation":id(4)});
    cases.push(target);
    let mut pin = intent();
    pin["specification"]["image"] =
        serde_json::json!({"reference":"codex-cli","resolved_digest":format!("sha256:{}", "a".repeat(64))});
    cases.push(pin);
    for request in cases {
        let (status, _) = route_request(app.clone(), Method::POST, "/environments/create", Some(request)).await;
        assert!(
            matches!(status, StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY),
            "{status}"
        );
    }
}

#[tokio::test]
async fn delegated_creation_cannot_borrow_operator_authority() {
    use crate::tests::OperatorRequestExt;
    let state = make_test_state();
    let (_, bearer) = delegate(&state, capsem_api::AgentOperation::Propose, vec![id(1)]);
    let app = crate::router_runtime::build_service_router(state);
    let request = axum::http::Request::post("/environments/create")
        .header("authorization", bearer)
        .header("content-type", "application/json")
        .header("x-capsem-actor", "operator")
        .body(axum::body::Body::from(serde_json::to_vec(&intent()).unwrap()))
        .unwrap();
    assert_eq!(
        app.operator_request(request).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn delegated_creation_queues_a_fork_for_the_exact_authenticated_owner() {
    use crate::tests::{insert_fake_instance_with_session_dir, OperatorRequestExt};

    let state = make_test_state();
    seed(&state).await;
    let session = id(3);
    insert_fake_instance_with_session_dir(&state, &session, std::process::id(), state.run_dir.join("create"));
    let mut binding = crate::environment_launch::EnvironmentBinding::starting(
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
    let (access, bearer) = delegate_sessions(
        &state,
        capsem_api::AgentOperation::Propose,
        vec![],
        vec![capsem_api::AgentSessionScope::new(session.clone(), generation.clone()).unwrap()],
    );
    let app = crate::router_runtime::build_service_router(state.clone());
    let send = |payload: serde_json::Value| {
        let app = app.clone();
        let request = axum::http::Request::post("/environments/create")
            .header("authorization", &bearer)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(payload.to_string()))
            .unwrap();
        async move {
            let response = app.operator_request(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024).await.unwrap();
            (status, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap())
        }
    };
    let mut proposal = intent();
    proposal["requesting_sandbox"] = serde_json::json!({"session_id":session,"generation":generation});
    let mut wrong_generation = proposal.clone();
    wrong_generation["requesting_sandbox"]["generation"] = id(4).into();
    assert_eq!(send(intent()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(wrong_generation).await.0, StatusCode::FORBIDDEN);

    let (status, queued) = send(proposal.clone()).await;
    assert_eq!(status, StatusCode::OK, "{queued}");
    let accepted: EnvironmentMutationResponse = serde_json::from_value(queued.clone()).unwrap();
    assert_eq!(accepted.decision, RequestState::Pending);
    assert_eq!(accepted.application, RequestApplicationState::Pending);
    assert_eq!(accepted.result, None);
    assert_eq!(send(proposal.clone()).await, (StatusCode::OK, queued.clone()));

    let (_, review) = route_request(app.clone(), Method::GET, &format!("/requests/{}/info", id(100)), None).await;
    assert_eq!(review["summary"]["actor"], format!("agent:{access}"));
    assert_eq!(
        review["summary"]["base"],
        serde_json::json!({"environment_id":id(1),"revision_id":id(2)})
    );
    assert_eq!(review["summary"]["requester"], proposal["requesting_sandbox"]);
    assert_eq!(review["proposed"]["specification"]["variables"]["EDITOR"], "vim");
    assert_eq!(
        state
            .environments
            .load_current(&id(1))
            .await
            .unwrap()
            .document
            .identity
            .revision_id,
        id(2)
    );
    let (status, changed) = route_request(
        app.clone(),
        Method::POST,
        &format!("/environments/{}/changes", id(1)),
        Some(serde_json::json!({
            "request_id": id(101), "base_revision_id": id(2),
            "specification": {"name": "development", "variables": {"EDITOR": "nano"}},
            "reason": "change the current environment",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    state
        .instances
        .lock()
        .unwrap()
        .get_mut(&session)
        .unwrap()
        .environment
        .as_mut()
        .unwrap()
        .desired
        .revision_id = changed["result"]["revision_id"].as_str().unwrap().into();
    assert_eq!(send(proposal.clone()).await, (StatusCode::OK, queued));
    proposal["reason"] = "different reviewed intent".into();
    assert_eq!(send(proposal).await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn unresolved_sources_do_not_persist_an_approvable_request() {
    let state = make_test_state();
    let app = crate::router_runtime::build_service_router(state.clone());
    let mut value = intent();
    value["specification"]["skills"] = serde_json::json!({"selected":[{"id":"example","version":"1.0.0"}]});
    let parsed: EnvironmentCreateRequest = serde_json::from_value(value.clone()).unwrap();
    parsed.validate().unwrap();
    let (status, body) = route_request(app, Method::POST, "/environments/create", Some(value)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(state
        .host_ledger
        .environment_request_snapshot(&id(100))
        .await
        .unwrap()
        .is_none());
    assert!(!body.to_string().contains("vim"));
}
