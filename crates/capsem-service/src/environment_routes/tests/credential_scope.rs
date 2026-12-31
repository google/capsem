//! An approved credential follows its sandbox across starts, and nothing else.
use super::*;
use crate::{
    environment_launch::EnvironmentBinding,
    tests::{insert_fake_instance_with_session_dir, install_empty_settings_env, OperatorRequestExt, SETTINGS_ENV_LOCK},
};
use capsem_credentials::{CredentialPersistence, CredentialStore, HttpCredentialBinding};
use capsem_logger::events::{environment::request::EnvironmentRequestPayload, EnvironmentRevisionParent};
use capsem_proto::proxy_credentials::{ProxyCredentialRequest, ProxyCredentialResponse, ProxyHeader};
use serde_json::json;

const MATERIAL: &str = "scope-fixture-material";

fn reference(environment: u64, revision: u64) -> EnvironmentRevisionParent {
    EnvironmentRevisionParent {
        environment_id: id(environment),
        revision_id: id(revision),
    }
}

fn credential() -> (uuid::Uuid, String) {
    let binding = HttpCredentialBinding::new(
        "https://scope.example",
        capsem_api::HttpCredentialPlacement::Header("authorization".into()),
    )
    .unwrap();
    let store = CredentialStore::global();
    let record = store
        .register_http(binding, MATERIAL, CredentialPersistence::Memory)
        .unwrap();
    let reference = store.http_reference(record.id, &[record.id]).unwrap().unwrap();
    (record.id, reference)
}

fn revision(
    reference: EnvironmentRevisionParent,
    fork_parent: Option<EnvironmentRevisionParent>,
    specification: Box<capsem_config::environment::EnvironmentSpecification>,
) -> PreparedEnvironmentRevision {
    PreparedEnvironmentRevision {
        payload_event_id: reference.revision_id[24..].into(),
        environment_id: reference.environment_id,
        revision_id: reference.revision_id,
        previous_revision_id: None,
        fork_parent,
        timestamp_unix_ms: 2,
        actor: "operator".into(),
        reason: "credential scope fixture".into(),
        request_id: None,
        specification,
    }
}

/// Register one running generation and return it.
fn run(state: &crate::ServiceState, session: &str, selected: &EnvironmentRevisionParent) -> uuid::Uuid {
    insert_fake_instance_with_session_dir(state, session, std::process::id(), state.run_dir.join(session));
    let mut binding = EnvironmentBinding::starting(selected.clone(), "acknowledged".into());
    binding.acknowledged = true;
    let generation = capsem_crypto::uuid_v4();
    let mut instances = state.instances.lock().unwrap();
    let instance = instances.get_mut(session).unwrap();
    instance.environment = Some(binding);
    instance.generation = generation;
    drop(instances);
    generation
}

/// Send one authorization header through the broker a session's proxy uses.
async fn proxied(
    state: &std::sync::Arc<crate::ServiceState>,
    session: &str,
    generation: uuid::Uuid,
    value: &str,
) -> ProxyCredentialResponse {
    let (service, client) = std::os::unix::net::UnixStream::pair().unwrap();
    let owner = crate::proxy_credentials::HttpCredentialOwner {
        state: std::sync::Arc::downgrade(state),
        vm_id: session.into(),
        generation,
    };
    let serving = tokio::spawn(crate::proxy_credentials::serve(service, Some(owner)));
    let (sender, receiver) =
        capsem_foundation::ipc_channel::channel_from_std::<ProxyCredentialRequest, ProxyCredentialResponse>(client)
            .unwrap();
    sender
        .send(ProxyCredentialRequest {
            request_id: 1,
            domain: "scope.example".into(),
            https_port: Some(443),
            headers: vec![ProxyHeader::new("authorization", value.as_bytes().to_vec())],
            query: None,
        })
        .await
        .unwrap();
    let response = receiver.recv().await.unwrap();
    drop(sender);
    drop(receiver);
    serving.await.unwrap().unwrap();
    response
}

fn substituted(response: &ProxyCredentialResponse) -> bool {
    matches!(response, ProxyCredentialResponse::Substituted { headers, .. }
        if headers.iter().any(|header| header.value == format!("Bearer {MATERIAL}").as_bytes()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_change_keeps_credentials_for_its_sandbox_across_restarts_only() {
    let _lock = SETTINGS_ENV_LOCK.lock().await;
    let directory = tempfile::tempdir().unwrap();
    let (_paths, _, _) = install_empty_settings_env(&directory);
    let state = make_test_state();
    let (binding, handle) = credential();
    let saved = format!(
        "name='development'\n[variables]\nEDITOR='vim'\n[secrets.api]\nbinding_id='{binding}'\nenv_name='API_KEY'"
    );
    state
        .environments
        .commit(
            revision(reference(1, 2), None, Box::new(toml::from_str(&saved).unwrap())),
            10,
        )
        .wait()
        .await
        .unwrap();

    let owner = id(3);
    let generation = run(&state, &owner, &reference(1, 2));
    let (_, bearer) = delegate_sessions(
        &state,
        capsem_api::AgentOperation::Propose,
        vec![],
        vec![capsem_api::AgentSessionScope::new(owner.clone(), generation.to_string()).unwrap()],
    );
    let app = crate::router_runtime::build_service_router(state.clone());
    let proposal = json!({
        "request_id": id(700), "base_revision_id": id(2), "reason": "use another editor",
        "specification": {
            "name": "development", "variables": {"EDITOR": "emacs"},
            "secrets": {"api": {"binding_id": binding, "env_name": "API_KEY"}},
        },
    });
    let request = axum::http::Request::post(format!("/environments/{}/changes", id(1)))
        .header("authorization", &bearer)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(proposal.to_string()))
        .unwrap();
    assert_eq!(app.operator_request(request).await.unwrap().status(), StatusCode::OK);
    let EnvironmentRequestPayload::Change { specification } = *state
        .host_ledger
        .environment_request_snapshot(&id(700))
        .await
        .unwrap()
        .unwrap()
        .payload
    else {
        panic!("an environment change was proposed");
    };
    // The approved fork is what the sandbox, its siblings and its VM forks name.
    let fork = reference(5, 6);
    state
        .environments
        .commit(revision(fork.clone(), Some(reference(1, 2)), specification), 10)
        .wait()
        .await
        .unwrap();

    state.instances.lock().unwrap().remove(&owner);
    for (session, granted) in [
        (owner, true),
        (id(4), false),
        (capsem_service::registry::new_persistent_vm_id(), false),
    ] {
        let launch = {
            let (session, fork) = (session.clone(), fork.clone());
            state
                .off_worker(move |state| {
                    let directory = state.run_dir.join(&session);
                    std::fs::create_dir_all(&directory).unwrap();
                    state.prepare_environment_policy(&session, &directory, Some(&fork))
                })
                .await
                .unwrap()
                .unwrap()
        };
        let unavailable: &[&str] = if granted { &[] } else { &["api"] };
        assert_eq!(launch.unavailable_credentials, unavailable, "{session}");
        let variables = launch.variables.unwrap();
        assert_eq!(variables["EDITOR"], "emacs");
        assert_eq!(variables.get("API_KEY"), granted.then_some(&handle), "{session}");
        let next = run(&state, &session, &fork);
        assert_ne!(next, generation);
        let response = proxied(&state, &session, next, &format!("Bearer {handle}")).await;
        assert_eq!(substituted(&response), granted, "{session}");
    }
    assert!(CredentialStore::global().revoke_http(binding).unwrap());
}

/// Commit a parent and one of its forks, each with the given secret tables.
async fn parent_and_fork(state: &crate::ServiceState, parent: &str, fork: &str) {
    for (reference, lineage, editor, secrets) in [
        (reference(1, 2), None, "vim", parent),
        (reference(5, 6), Some(reference(1, 2)), "emacs", fork),
    ] {
        let source = format!("name='development'\n[variables]\nEDITOR='{editor}'\n{secrets}");
        state
            .environments
            .commit(
                revision(reference, lineage, Box::new(toml::from_str(&source).unwrap())),
                10,
            )
            .wait()
            .await
            .unwrap();
    }
}

fn promotion(request: u64) -> serde_json::Value {
    json!({
        "request_id": id(request), "base_revision_id": id(2), "reason": "adopt the reviewed fork",
        "source": {"environment_id": id(5), "revision_id": id(6)},
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn promotion_keeps_the_parents_bindings_and_never_adopts_the_forks() {
    let _lock = SETTINGS_ENV_LOCK.lock().await;
    let directory = tempfile::tempdir().unwrap();
    let (_paths, _, _) = install_empty_settings_env(&directory);
    let shared = format!("[secrets.api]\nbinding_id='{}'\nenv_name='API_KEY'\n", id(40));
    let scope = format!(
        "[secrets.api.sandbox]\nsession_id='{}'\ngeneration='{}'\n",
        id(3),
        id(4)
    );
    let promote = format!("/environments/{}/promote", id(1));

    let state = make_test_state();
    parent_and_fork(&state, &shared, &format!("{shared}{scope}")).await;
    let app = crate::router_runtime::build_service_router(state.clone());
    let (status, body) = route_request(app, Method::POST, &promote, Some(promotion(710))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let promoted = state.environments.load_current(&id(1)).await.unwrap().document;
    assert_eq!(promoted.specification.variables["EDITOR"], "emacs");
    let binding = &promoted.specification.secrets["api"];
    assert_eq!(binding.binding_id, id(40));
    assert!(
        binding.sandbox.is_none(),
        "the parent's shared approval must not narrow to the fork's sandbox"
    );

    let state = make_test_state();
    let requested = format!("[secrets.requested]\nbinding_id='{}'\n", id(41));
    parent_and_fork(&state, &shared, &format!("{shared}{scope}{requested}")).await;
    let app = crate::router_runtime::build_service_router(state.clone());
    let (status, body) = route_request(app, Method::POST, &promote, Some(promotion(711))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("requested"), "{body}");
    let parent = state.environments.load_current(&id(1)).await.unwrap().document;
    assert_eq!(parent.identity.revision_id, id(2));
    assert!(state
        .host_ledger
        .environment_request_snapshot(&id(711))
        .await
        .unwrap()
        .is_none());

    // A fork that dropped the parent's binding does not revoke it on promotion.
    let state = make_test_state();
    parent_and_fork(&state, &shared, "").await;
    let app = crate::router_runtime::build_service_router(state.clone());
    let (status, body) = route_request(app, Method::POST, &promote, Some(promotion(712))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let promoted = state.environments.load_current(&id(1)).await.unwrap().document;
    assert_eq!(promoted.specification.secrets["api"].binding_id, id(40));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_rule_that_cannot_take_effect_is_reported_and_never_promoted() {
    let _lock = SETTINGS_ENV_LOCK.lock().await;
    let directory = tempfile::tempdir().unwrap();
    let (_paths, _, _) = install_empty_settings_env(&directory);
    let rules = [
        ("keep-secret", "file.read.path == \"secret.txt\""),
        ("keep-udp", "udp.port == \"53\""),
        ("keep-tool", "model.tool_call.valid == \"true\""),
        ("keep-host", "http.host == \"a.example\""),
    ]
    .map(|(id, condition)| format!("[access.custom.{id}]\nname='{id}'\naction='block'\nmatch='{condition}'\n"))
    .concat();
    let state = make_test_state();
    parent_and_fork(&state, "", &rules).await;
    let app = crate::router_runtime::build_service_router(state.clone());

    let list = format!("/environments/{}/rules/list", id(5));
    let (status, body) = route_request(app.clone(), Method::GET, &list, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed: capsem_api::environments::EnvironmentRuleListResponse = serde_json::from_value(body).unwrap();
    let mut unenforced: Vec<_> = listed
        .access
        .iter()
        .filter_map(|rule| Some((rule.id.as_str(), rule.unenforced_reason.as_deref()?)))
        .collect();
    unenforced.sort_unstable();
    let [(secret, read), (tool, model), (udp, traffic)] = unenforced[..] else {
        panic!("{unenforced:?}");
    };
    assert_eq!(
        [secret, tool, udp],
        ["keep-secret", "keep-tool", "keep-udp"].map(|key| format!("environment.access.{key}"))
    );
    assert!(read.contains("`file.read`"), "{read}");
    assert!(model.contains("`model.tool_call`"), "{model}");
    assert!(traffic.contains("`udp`"), "{traffic}");

    let promote = format!("/environments/{}/promote", id(1));
    let (status, body) = route_request(app, Method::POST, &promote, Some(promotion(713))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body.to_string();
    assert!(
        message.contains("keep-") && message.contains("remove the rule from the fork, then promote again"),
        "{message}"
    );
    assert!(state
        .host_ledger
        .environment_request_snapshot(&id(713))
        .await
        .unwrap()
        .is_none());
    let parent = state.environments.load_current(&id(1)).await.unwrap().document;
    assert_eq!(parent.identity.revision_id, id(2));
}
