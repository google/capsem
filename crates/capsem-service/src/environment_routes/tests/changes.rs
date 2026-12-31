use super::*;
use capsem_api::{requests::RequestApplicationState, EnvironmentMutationResponse};
use serde_json::json;

fn intent(n: u64) -> serde_json::Value {
    json!({"request_id": id(n), "base_revision_id":id(2), "specification":{"name":"development","variables":{"EDITOR":"emacs"}},"reason":"change development environment"})
}

#[tokio::test]
async fn credential_request_by_origin_accepts_registration_into_the_same_review() {
    use crate::tests::{insert_fake_instance_with_session_dir, OperatorRequestExt, SETTINGS_ENV_LOCK};

    let _settings = SETTINGS_ENV_LOCK.lock().await;
    let state = make_test_state();
    seed(&state).await;
    let session = id(3);
    insert_fake_instance_with_session_dir(&state, &session, std::process::id(), state.run_dir.join(&session));
    let generation = {
        let mut instances = state.instances.lock().unwrap();
        let instance = instances.get_mut(&session).unwrap();
        let mut selected = crate::environment_launch::EnvironmentBinding::starting(
            capsem_logger::events::EnvironmentRevisionParent {
                environment_id: id(1),
                revision_id: id(2),
            },
            "acknowledged".into(),
        );
        selected.acknowledged = true;
        instance.environment = Some(selected);
        let generation = instance.generation.to_string();
        drop(instances);
        generation
    };
    let (_, bearer) = delegate_sessions(
        &state,
        capsem_api::AgentOperation::Propose,
        vec![],
        vec![capsem_api::AgentSessionScope::new(session.clone(), generation.clone()).unwrap()],
    );
    let app = crate::router_runtime::build_service_router(state.clone());
    let binding = json!({"origin":"https://new-service.example:8443",
                         "placement":{"kind":"header","name":"authorization"}});
    let call = |path: &str, body: serde_json::Value, authorization: Option<&str>| {
        let request = axum::http::Request::post(path).header("content-type", "application/json");
        let request = match authorization {
            Some(value) => request.header("authorization", value),
            None => request,
        };
        request.body(axum::body::Body::from(body.to_string())).unwrap()
    };
    let request = || {
        call(
            &format!("/vms/{session}/credentials/request"),
            json!({"binding": binding}),
            Some(&bearer),
        )
    };
    let response = app.clone().operator_request(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let receipt: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 32 * 1024).await.unwrap()).unwrap();
    assert_eq!(receipt["request"]["decision"], "pending");
    assert!(receipt.get("registration").is_none());
    assert!(receipt.get("credential_ref").is_none());
    let (_, other_agent) = delegate_sessions(
        &state,
        capsem_api::AgentOperation::Propose,
        vec![],
        vec![capsem_api::AgentSessionScope::new(session.clone(), generation).unwrap()],
    );
    let response = app
        .clone()
        .operator_request(call(
            &format!("/vms/{session}/credentials/request"),
            json!({"binding":{"origin":"https://NEW-SERVICE.example:8443/",
                           "placement":{"kind":"header","name":"Authorization"}}}),
            Some(&other_agent),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let repeated: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 32 * 1024).await.unwrap()).unwrap();
    assert_eq!(repeated, receipt);
    let info = app
        .clone()
        .operator_request(
            axum::http::Request::get(format!(
                "/requests/{}/info",
                receipt["request"]["request_id"].as_str().unwrap()
            ))
            .body(axum::body::Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(info.status(), StatusCode::OK);
    let review: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(info.into_body(), 32 * 1024).await.unwrap()).unwrap();
    assert_eq!(review["credential_registration"]["binding"], binding);
    let binding_id = review["credential_registration"]["binding_id"].as_str().unwrap();
    let wrong = json!({"origin":"https://different.example:8443", "placement":binding["placement"]});
    let register = |binding, authorization| {
        call(
            "/credentials/inject",
            json!({"binding_id": binding_id, "binding": binding, "value":"fixture-material", "storage":"memory"}),
            authorization,
        )
    };
    let response = app
        .clone()
        .operator_request(register(binding.clone(), Some(&bearer)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = app.clone().operator_request(register(wrong, None)).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = app
        .clone()
        .operator_request(register(binding.clone(), None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = app.operator_request(request()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let repeated: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 32 * 1024).await.unwrap()).unwrap();
    assert_eq!(repeated["request"], receipt["request"]);
    assert!(repeated.get("registration").is_none());
    assert!(repeated.get("credential_ref").is_none());
}

#[tokio::test]
async fn delegated_credential_request_reuses_one_review_for_the_bound_sandbox() {
    use crate::tests::{insert_fake_instance_with_session_dir, OperatorRequestExt, SETTINGS_ENV_LOCK};
    use capsem_credentials::{CredentialPersistence, CredentialStore, HttpCredentialBinding};

    let _settings = SETTINGS_ENV_LOCK.lock().await;
    let state = make_test_state();
    seed(&state).await;
    let binding = HttpCredentialBinding::new(
        "https://service.example:8443",
        capsem_api::HttpCredentialPlacement::Header("authorization".into()),
    )
    .unwrap();
    let credential = CredentialStore::global()
        .register_http(binding, "test-only-material", CredentialPersistence::Memory)
        .unwrap();
    for session in [id(3), id(4)] {
        insert_fake_instance_with_session_dir(&state, &session, std::process::id(), state.run_dir.join(&session));
        let mut selection = crate::environment_launch::EnvironmentBinding::starting(
            capsem_logger::events::EnvironmentRevisionParent {
                environment_id: id(1),
                revision_id: id(2),
            },
            "acknowledged".into(),
        );
        selection.acknowledged = true;
        state.instances.lock().unwrap().get_mut(&session).unwrap().environment = Some(selection);
    }
    let generation = state.instances.lock().unwrap()[&id(3)].generation.to_string();
    let (_, bearer) = delegate_sessions(
        &state,
        capsem_api::AgentOperation::Propose,
        vec![],
        vec![capsem_api::AgentSessionScope::new(id(3), generation.clone()).unwrap()],
    );
    let app = crate::router_runtime::build_service_router(state.clone());
    let send = |session, bearer: &str| {
        axum::http::Request::post(format!("/vms/{session}/credentials/request"))
            .header("authorization", bearer)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(json!({"binding_id": credential.id}).to_string()))
            .unwrap()
    };
    let mut accepted = None;
    for _ in 0..2 {
        let response = app.clone().operator_request(send(id(3), &bearer)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 32 * 1024).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["request"]["decision"], "pending");
        assert!(body.get("credential_ref").is_none());
        if let Some(first) = &accepted {
            assert_eq!(&body, first);
        } else {
            accepted = Some(body);
        }
    }
    let response = app.clone().operator_request(send(id(4), &bearer)).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let accepted = accepted.unwrap();
    let request_id = accepted["request"]["request_id"].as_str().unwrap();
    let (_, another_agent) = delegate_sessions(
        &state,
        capsem_api::AgentOperation::Propose,
        vec![],
        vec![capsem_api::AgentSessionScope::new(id(3), generation.clone()).unwrap()],
    );
    let duplicate = app.clone().operator_request(send(id(3), &another_agent)).await.unwrap();
    assert_eq!(duplicate.status(), StatusCode::OK);
    let body = axum::body::to_bytes(duplicate.into_body(), 32 * 1024).await.unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap(), accepted);
    let origin_request = axum::http::Request::post(format!("/vms/{}/credentials/request", id(3)))
        .header("authorization", &another_agent)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(
            json!({"binding":{"origin":"https://service.example:8443",
                              "placement":{"kind":"header","name":"authorization"}}})
            .to_string(),
        ))
        .unwrap();
    let by_origin = app.clone().operator_request(origin_request).await.unwrap();
    assert_eq!(by_origin.status(), StatusCode::OK);
    let body = axum::body::to_bytes(by_origin.into_body(), 32 * 1024).await.unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap(), accepted);
    let saved = state
        .host_ledger
        .environment_request_snapshot(request_id)
        .await
        .unwrap()
        .unwrap();
    let requester = saved.record.requester.unwrap();
    assert_eq!(requester.session_id, id(3));
    assert_eq!(requester.generation, generation);
    assert!(saved.record.reason.contains("https://service.example:8443"));
    assert!(!saved.record.reason.contains("test-only-material"));

    // Model a reviewed fork after its live policy has been acknowledged.
    let capsem_logger::events::environment::request::EnvironmentRequestPayload::Change { specification } =
        *saved.payload
    else {
        panic!("credential request did not propose a binding");
    };
    let applied = capsem_logger::events::EnvironmentRevisionParent {
        environment_id: id(5),
        revision_id: id(6),
    };
    state
        .environments
        .commit(
            capsem_logger::events::PreparedEnvironmentRevision {
                environment_id: applied.environment_id.clone(),
                revision_id: applied.revision_id.clone(),
                previous_revision_id: None,
                fork_parent: Some(capsem_logger::events::EnvironmentRevisionParent {
                    environment_id: id(1),
                    revision_id: id(2),
                }),
                timestamp_unix_ms: 3,
                actor: "operator".into(),
                reason: "approved credential binding".into(),
                request_id: None,
                payload_event_id: "abcdef012346".into(),
                specification,
            },
            10,
        )
        .wait()
        .await
        .unwrap();
    let sibling_generation = {
        let mut instances = state.instances.lock().unwrap();
        let binding = instances.get_mut(&id(3)).unwrap().environment.as_mut().unwrap();
        binding.live_policy = applied.clone();
        binding.desired = applied.clone();
        let sibling = instances.get_mut(&id(4)).unwrap();
        let binding = sibling.environment.as_mut().unwrap();
        binding.live_policy = applied.clone();
        binding.desired = applied;
        let generation = sibling.generation.to_string();
        drop(instances);
        generation
    };
    let response = app.clone().operator_request(send(id(3), &bearer)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 32 * 1024).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["kind"], "granted");
    assert_eq!(body["binding"]["origin"], "https://service.example:8443");
    assert_eq!(
        body["credential_ref"],
        CredentialStore::global()
            .http_reference(credential.id, &[credential.id])
            .unwrap()
            .unwrap()
    );
    assert!(!body.to_string().contains("test-only-material"));

    for (session, owner_generation, expected) in [
        (
            id(3),
            generation.clone(),
            json!([{
                "binding_id": credential.id,
                "binding": {
                    "origin": "https://service.example:8443",
                    "placement": {"kind": "header", "name": "authorization"},
                },
            }]),
        ),
        (id(4), sibling_generation.clone(), json!([])),
    ] {
        let (_, bearer) = delegate_sessions(
            &state,
            capsem_api::AgentOperation::Inspect,
            vec![],
            vec![capsem_api::AgentSessionScope::new(session.clone(), owner_generation).unwrap()],
        );
        let request = |path: String| {
            axum::http::Request::get(path)
                .header("authorization", &bearer)
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let host_list = app
            .clone()
            .operator_request(request("/credentials".into()))
            .await
            .unwrap();
        assert_eq!(host_list.status(), StatusCode::FORBIDDEN);
        let listed = app
            .clone()
            .operator_request(request(format!("/vms/{session}/credentials")))
            .await
            .unwrap();
        assert_eq!(listed.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(listed.into_body(), 4096).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body, json!({"bindings": expected}));
    }

    let sibling = app.clone().operator_request(send(id(4), &bearer)).await.unwrap();
    assert_eq!(sibling.status(), StatusCode::FORBIDDEN);
    let (_, sibling_bearer) = delegate_sessions(
        &state,
        capsem_api::AgentOperation::Propose,
        vec![],
        vec![capsem_api::AgentSessionScope::new(id(4), sibling_generation).unwrap()],
    );
    let sibling = app
        .clone()
        .operator_request(send(id(4), &sibling_bearer))
        .await
        .unwrap();
    assert_eq!(sibling.status(), StatusCode::OK);
    let body = axum::body::to_bytes(sibling.into_body(), 32 * 1024).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["kind"], "review");
    assert!(body.get("credential_ref").is_none());

    assert!(CredentialStore::global().revoke_http(credential.id).unwrap());
    let revoked = app.operator_request(send(id(3), &bearer)).await.unwrap();
    assert_eq!(revoked.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delegated_proposal_freezes_its_original_generation_and_historical_base_for_review() {
    use crate::tests::{insert_fake_instance_with_session_dir, OperatorRequestExt};

    let state = make_test_state();
    seed(&state).await;
    let session_id = id(3);
    insert_fake_instance_with_session_dir(&state, &session_id, std::process::id(), state.run_dir.join("scope"));
    let generation = {
        let mut instances = state.instances.lock().unwrap();
        let instance = instances.get_mut(&session_id).unwrap();
        let mut binding = crate::environment_launch::EnvironmentBinding::starting(
            capsem_logger::events::EnvironmentRevisionParent {
                environment_id: id(1),
                revision_id: id(2),
            },
            "acknowledged".into(),
        );
        binding.acknowledged = true;
        instance.environment = Some(binding);
        let generation = instance.generation.to_string();
        drop(instances);
        generation
    };
    let (access, bearer) = delegate_sessions(
        &state,
        capsem_api::AgentOperation::Propose,
        vec![],
        vec![capsem_api::AgentSessionScope::new(session_id.clone(), generation.clone()).unwrap()],
    );
    let app = crate::router_runtime::build_service_router(state.clone());
    let path = format!("/environments/{}/changes", id(1));
    let mut shared_edit = intent(102);
    shared_edit["specification"]["variables"]["EDITOR"] = "nano".into();
    assert_eq!(
        route_request(app.clone(), Method::POST, &path, Some(shared_edit))
            .await
            .0,
        StatusCode::OK
    );
    let committed_head = state.environments.load_current(&id(1)).await.unwrap().document;
    assert_ne!(committed_head.identity.revision_id, id(2));
    let send = |payload: serde_json::Value| {
        axum::http::Request::post(&path)
            .header("authorization", &bearer)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(payload.to_string()))
            .unwrap()
    };
    for attempt in 0..2 {
        let response = app.clone().operator_request(send(intent(103))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "submission {attempt}");
        let bytes = axum::body::to_bytes(response.into_body(), 32 * 1024).await.unwrap();
        let accepted: EnvironmentMutationResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(accepted.decision, capsem_api::requests::RequestState::Pending);
        assert_eq!(accepted.application, RequestApplicationState::Pending);
        assert_eq!(accepted.result, None);
    }
    let pending = state
        .host_ledger
        .environment_request_snapshot(&id(103))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.record.actor, format!("agent:{access}"));
    assert_eq!(pending.record.base_revision_id, Some(id(2)));
    let requester = pending.record.requester.unwrap();
    assert_eq!(requester.session_id, session_id);
    assert_eq!(requester.generation, generation);
    assert!(matches!(
        *pending.payload,
        capsem_logger::events::environment::request::EnvironmentRequestPayload::Change { specification }
            if specification.variables.get("EDITOR").is_some_and(|value| value == "emacs")
    ));
    assert_eq!(
        state.environments.load_current(&id(1)).await.unwrap().document,
        committed_head
    );

    let (status, page) = route_request(
        app.clone(),
        Method::GET,
        "/requests/list?limit=1&pending_only=true",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let summary = &page["requests"][0];
    assert_eq!(summary["request_id"], id(103));
    assert_eq!(summary["kind"], "environment_change");
    assert_eq!(summary["requester"]["session_id"], session_id);
    assert_eq!(summary["requester"]["generation"], generation);
    assert_eq!(summary["decision"], "pending");
    assert_eq!(summary["application"], "pending");
    let cursor = page["next_cursor"].as_i64().unwrap();
    let (_, next) = route_request(
        app.clone(),
        Method::GET,
        &format!("/requests/list?limit=1&pending_only=true&after={cursor}"),
        None,
    )
    .await;
    assert_eq!(next, json!({"requests": [], "next_cursor": null}));

    let review_path = format!("/requests/{}/info", id(103));
    let (status, detail) = route_request(app.clone(), Method::GET, &review_path, None).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(&detail["summary"], summary);
    assert_eq!(detail["observed_revision"], pending.record.payload_event_id);
    assert_eq!(detail["base"]["specification"]["variables"]["EDITOR"], "vim");
    assert_eq!(detail["proposed"]["specification"]["variables"]["EDITOR"], "emacs");
    assert_eq!(detail["proposed"]["availability"], "complete");
    assert_eq!(detail["restart_required"], true);
    let unauthorized = axum::http::Request::get(&review_path)
        .header("authorization", &bearer)
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().operator_request(unauthorized).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    let mut different = intent(103);
    different["reason"] = "different proposal".into();
    assert_eq!(
        app.clone().operator_request(send(different)).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let mut forged = intent(104);
    forged["requesting_sandbox"] = json!({"session_id": id(8), "generation": id(9)});
    assert_eq!(
        app.clone().operator_request(send(forged)).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    assert!(state
        .host_ledger
        .environment_request_snapshot(&id(104))
        .await
        .unwrap()
        .is_none());

    let mut metadata_only = intent(105);
    metadata_only["specification"]["variables"]["EDITOR"] = "vim".into();
    metadata_only["specification"]["description"] = "new description".into();
    assert_eq!(
        app.clone()
            .operator_request(send(metadata_only))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let (_, metadata_review) =
        route_request(app.clone(), Method::GET, &format!("/requests/{}/info", id(105)), None).await;
    assert_eq!(metadata_review["restart_required"], false);

    // A previous approval can have saved changes that the running VM has yet
    // to boot with. A second metadata edit must still report that restart.
    let desired_revision = committed_head.identity.revision_id;
    state
        .instances
        .lock()
        .unwrap()
        .get_mut(&session_id)
        .unwrap()
        .environment
        .as_mut()
        .unwrap()
        .desired
        .revision_id = desired_revision.clone();
    let mut carried = intent(106);
    carried["base_revision_id"] = desired_revision.into();
    carried["specification"]["variables"]["EDITOR"] = "nano".into();
    carried["specification"]["description"] = "new description".into();
    assert_eq!(
        app.clone().operator_request(send(carried)).await.unwrap().status(),
        StatusCode::OK
    );
    let (_, carried_review) =
        route_request(app.clone(), Method::GET, &format!("/requests/{}/info", id(106)), None).await;
    assert_eq!(carried_review["restart_required"], true);
    let (status, stale_review) = route_request(app, Method::GET, &review_path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(stale_review.get("restart_required").is_none());
}

#[tokio::test]
async fn operator_changes_publish_linear_history_and_reconcile_without_reapplying() {
    let state = make_test_state();
    seed(&state).await;
    let app = crate::router_runtime::build_service_router(state.clone());
    let path = format!("/environments/{}/changes", id(1));
    let (status, body) = route_request(app.clone(), Method::POST, &path, Some(intent(100))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let changed: EnvironmentMutationResponse = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(changed.environment_id, id(1));
    assert_eq!(changed.application, RequestApplicationState::Applied);
    assert_eq!(
        body["saved_diff"],
        json!({
            "base": {"environment_id": id(1), "revision_id": id(2)},
            "changes": [{"setting": "variables", "timing": "next_start"}],
        })
    );
    assert!(!body.to_string().contains("emacs"));
    let current = state.environments.load_current(&id(1)).await.unwrap();
    assert_eq!(current.revision.previous_revision_id, Some(id(2)));
    assert_eq!(current.document.specification.variables["EDITOR"], "emacs");
    assert_eq!(
        current.document.identity.revision_id,
        changed.result.unwrap().revision_id
    );
    assert_eq!(
        route_request(app.clone(), Method::POST, &path, Some(intent(100))).await,
        (StatusCode::OK, body)
    );
    let (status, _) = route_request(app.clone(), Method::POST, &path, Some(intent(101))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(state
        .host_ledger
        .environment_request_snapshot(&id(101))
        .await
        .unwrap()
        .is_none());
    let mut contradictory = intent(100);
    contradictory["reason"] = "changed meaning".into();
    assert_eq!(
        route_request(app.clone(), Method::POST, &path, Some(contradictory))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let (status, view) = route_request(app, Method::GET, &format!("/environments/{}/info", id(1)), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["document"]["specification"]["variables"]["EDITOR"], "emacs");
}

#[tokio::test]
async fn application_preview_requires_explicit_mode_and_never_creates_a_request() {
    let state = make_test_state();
    seed(&state).await;
    let app = crate::router_runtime::build_service_router(state.clone());
    let path = format!("/environments/{}/apply", id(1));
    let preview_path = format!("{path}?preview=true");
    let selection = json!({
        "base_revision_id": id(2),
        "revision_id": id(2),
        "targets": [{"session_id": id(3), "generation": id(4), "base": {
            "environment_id": id(1), "revision_id": id(2),
        }}],
    });
    let mut apply = selection.clone();
    apply["request_id"] = id(100).into();
    apply["reason"] = "apply the reviewed sandbox selection".into();
    for (uri, body, expected) in [
        (&path, selection.clone(), StatusCode::BAD_REQUEST),
        (&preview_path, apply, StatusCode::BAD_REQUEST),
        (&preview_path, selection, StatusCode::CONFLICT),
    ] {
        assert_eq!(
            route_request(app.clone(), Method::POST, uri, Some(body)).await.0,
            expected,
            "{uri}"
        );
    }
    assert!(state
        .host_ledger
        .environment_request_snapshot(&id(100))
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn changes_reject_forged_authority_requesters_and_self_attested_pins() {
    let state = make_test_state();
    seed(&state).await;
    let app = crate::router_runtime::build_service_router(state.clone());
    let path = format!("/environments/{}/changes", id(1));
    for field in ["actor", "requesting_sandbox", "pin"] {
        let mut value = intent(100);
        match field {
            "actor" => value["actor"] = "operator".into(),
            "requesting_sandbox" => value["requesting_sandbox"] = json!({"session_id":id(3),"generation":id(4)}),
            _ => {
                value["specification"]["image"] =
                    json!({"reference":"development:stable","resolved_digest":format!("sha256:{}","a".repeat(64))})
            }
        }
        let (status, body) = route_request(app.clone(), Method::POST, &path, Some(value)).await;
        assert!(
            matches!(status, StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY),
            "{status}: {body}"
        );
        assert!(!body.to_string().contains("emacs"));
    }
    assert!(state
        .host_ledger
        .environment_request_snapshot(&id(100))
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn changes_distinguish_malformed_missing_and_untrusted_callers() {
    use crate::tests::OperatorRequestExt;
    let state = make_test_state();
    seed(&state).await;
    let (_, bearer) = delegate(&state, capsem_api::AgentOperation::Propose, vec![id(1)]);
    let app = crate::router_runtime::build_service_router(state);
    for (id, expected) in [
        ("not-a-uuid".to_string(), StatusCode::BAD_REQUEST),
        (id(99), StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            route_request(
                app.clone(),
                Method::POST,
                &format!("/environments/{id}/changes"),
                Some(intent(100))
            )
            .await
            .0,
            expected
        );
    }
    let request = axum::http::Request::post(format!("/environments/{}/changes", id(1)))
        .header("authorization", bearer)
        .header("content-type", "application/json")
        .header("x-capsem-actor", "operator")
        .body(axum::body::Body::from(serde_json::to_vec(&intent(100)).unwrap()))
        .unwrap();
    assert_eq!(
        app.operator_request(request).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn saving_refuses_mcp_credential_bindings_and_names_the_server_and_field() {
    let state = make_test_state();
    seed(&state).await;
    let app = crate::router_runtime::build_service_router(state.clone());
    let remote = json!({"kind": "remote", "url": "https://mcp.example/rpc", "binding_id": id(40)});
    let worker = json!({"kind": "sandbox", "executable": "worker",
                        "secrets": {"api": {"binding_id": id(40), "env_name": "API_KEY"}}});
    for (request, server, definition, field) in [
        (730, "tracker", remote, "binding_id"),
        (732, "worker", worker, "secrets.api"),
    ] {
        let mut change = intent(request);
        change["specification"]["mcps"] = json!({"servers": {server: definition}});
        let mut create = change.clone();
        create["request_id"] = id(request + 1).into();
        create.as_object_mut().unwrap().remove("base_revision_id");
        for (path, body) in [
            (format!("/environments/{}/changes", id(1)), change),
            ("/environments/create".to_string(), create),
        ] {
            let request_id = body["request_id"].as_str().unwrap().to_owned();
            let (status, body) = route_request(app.clone(), Method::POST, &path, Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
            let message = body.to_string();
            assert!(message.contains(server) && message.contains(field), "{path}: {message}");
            assert!(state
                .host_ledger
                .environment_request_snapshot(&request_id)
                .await
                .unwrap()
                .is_none());
        }
    }

    use crate::tests::OperatorRequestExt;
    let bearer = super::request_lifetime::sandbox(&state);
    let mut proposal = intent(734);
    proposal["specification"]["mcps"] = json!({"servers": {"tracker": {
        "kind": "remote", "url": "https://mcp.example/rpc", "binding_id": id(40),
    }}});
    let request = axum::http::Request::post(format!("/environments/{}/changes", id(1)))
        .header("authorization", bearer)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(proposal.to_string()))
        .unwrap();
    let response = app.operator_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn saving_and_proposing_refuse_a_rule_that_cannot_stop_a_file_read() {
    use crate::tests::OperatorRequestExt;
    let state = make_test_state();
    seed(&state).await;
    let app = crate::router_runtime::build_service_router(state.clone());
    let with_rule = |request| {
        let mut change = intent(request);
        change["specification"]["access"] = json!({"custom": {"keep-secret": {
            "name": "Keep secret", "action": "block", "match": "file.read.path == \"secret.txt\"",
        }}});
        change
    };
    let change = with_rule(740);
    let mut create = with_rule(741);
    create.as_object_mut().unwrap().remove("base_revision_id");
    for (path, body) in [
        (format!("/environments/{}/changes", id(1)), change),
        ("/environments/create".to_string(), create),
    ] {
        let request_id = body["request_id"].as_str().unwrap().to_owned();
        let (status, body) = route_request(app.clone(), Method::POST, &path, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        let message = body.to_string();
        assert!(
            message.contains("keep-secret") && message.contains("reads a file"),
            "{path}: {message}"
        );
        assert!(state
            .host_ledger
            .environment_request_snapshot(&request_id)
            .await
            .unwrap()
            .is_none());
    }

    let bearer = super::request_lifetime::sandbox(&state);
    let request = axum::http::Request::post(format!("/environments/{}/changes", id(1)))
        .header("authorization", bearer)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(with_rule(742).to_string()))
        .unwrap();
    let response = app.operator_request(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}
