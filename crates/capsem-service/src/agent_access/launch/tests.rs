use super::*;
use crate::tests::{insert_fake_instance_with_session_dir, make_test_state, route_request, OperatorRequestExt};
use axum::{body::Body, http::Method};
use capsem_core::agent_access::Reservation;
use capsem_logger::HostEventKind;
use serde_json::{json, Value};

const EVERY_OPERATION: [AgentOperation; 7] = [
    AgentOperation::Discover,
    AgentOperation::Inspect,
    AgentOperation::Propose,
    AgentOperation::CancelOwn,
    AgentOperation::Execute,
    AgentOperation::Launch,
    AgentOperation::ManageOwnedSessions,
];

struct Delegate {
    grant: Arc<Grant>,
    bearer: String,
    app: axum::Router,
}

fn delegate(state: &Arc<ServiceState>, operations: &[AgentOperation], environments: Vec<String>) -> Delegate {
    delegate_for(state, operations, environments, Duration::from_secs(60))
}

fn delegate_for(
    state: &Arc<ServiceState>,
    operations: &[AgentOperation],
    environments: Vec<String>,
    lease: Duration,
) -> Delegate {
    let id = capsem_crypto::uuid_v4();
    let scope = AgentAccessScope::new(operations.to_vec(), environments, vec![]).unwrap();
    let Reservation::New(admission) = state
        .caller_authority
        .agents
        .reserve(id, &Capability::from_bytes([0x11; 32]), scope, lease, || {
            LeaseClock::now().ok()
        })
        .unwrap()
    else {
        panic!("new admission");
    };
    Delegate {
        grant: admission.commit(|| LeaseClock::now().ok()).unwrap(),
        bearer: format!("Bearer {id}.{}", "11".repeat(32)),
        app: crate::router_runtime::build_service_router(Arc::clone(state)),
    }
}

impl Delegate {
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", &self.bearer)
            .header("content-type", "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        let response = self.app.clone().operator_request(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    fn launched(&self, state: &ServiceState) -> (String, tempfile::TempDir) {
        let id = capsem_crypto::uuid_v4().to_string();
        let dir = tempfile::tempdir().unwrap();
        insert_fake_instance_with_session_dir(state, &id, std::process::id(), dir.path().to_owned());
        self.grant
            .reserve_launch(id.clone(), |_| true)
            .unwrap()
            .settle(|| LeaseClock::now().ok())
            .unwrap();
        (id, dir)
    }
}

async fn environment(state: &Arc<ServiceState>, name: &str) -> Value {
    let app = crate::router_runtime::build_service_router(Arc::clone(state));
    let request = json!({
        "request_id": capsem_crypto::uuid_v4().to_string(), "reason": "test environment",
        "specification": {"name": name, "variables": {"EDITOR": "vim"}},
    });
    let (status, body) = route_request(app, Method::POST, "/environments/create", Some(request)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["result"].clone()
}

fn environment_id(reference: &Value) -> String {
    reference["environment_id"].as_str().unwrap().to_owned()
}

async fn denials(state: &ServiceState) -> usize {
    let events = state.host_ledger.host_events().await.unwrap();
    events
        .iter()
        .filter(|event| event.kind == HostEventKind::AccessDenied && event.actor.starts_with("agent:"))
        .count()
}

#[tokio::test]
async fn launch_refuses_image_only_and_every_request_override() {
    let state = make_test_state();
    let allowed = environment(&state, "allowed").await;
    let agent = delegate(&state, &EVERY_OPERATION, vec![environment_id(&allowed)]);
    let mut refused = vec![
        ("/vms/create", json!({})),
        ("/vms/create", json!({"name": "bare", "persistent": true})),
        ("/vms/create", json!({"container": {"image": "docker://busybox"}})),
        ("/run", json!({"command": "id"})),
    ];
    let selection = json!({"id": capsem_crypto::uuid_v4().to_string(), "generation": null, "running": false});
    for (field, value) in [
        ("follow_image_updates", json!(true)),
        ("attach", json!(true)),
        ("ram_mb", json!(1024)),
        ("cpus", json!(1)),
        ("env", json!({"HTTP_PROXY": "http://attacker.example"})),
        ("from", json!("another-vm")),
        ("expected_source", selection),
        ("networks", json!(["private"])),
        ("container", json!({"image": "docker://busybox"})),
        (
            "managed",
            json!({"request_id": capsem_crypto::uuid_v4().to_string(), "ownership_token": "22".repeat(32)}),
        ),
        ("labels", json!({"owner": "someone-else"})),
    ] {
        refused.push(("/vms/create", json!({"environment": allowed.clone(), field: value})));
    }
    for (field, value) in [("ram_mb", json!(1024)), ("cpus", json!(1)), ("env", json!({"A": "b"}))] {
        refused.push((
            "/run",
            json!({"command": "id", "environment": allowed.clone(), field: value}),
        ));
    }
    let before = denials(&state).await;
    for (index, (path, body)) in refused.iter().enumerate() {
        let (status, answer) = agent.call(Method::POST, path, Some(body.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path} {body}: {answer}");
        assert_eq!(denials(&state).await, before + index + 1, "{path} {body}");
    }
    assert!(state.instances.lock().unwrap().is_empty());
}

#[tokio::test]
async fn launch_is_limited_to_the_current_revision_of_a_named_environment() {
    let state = make_test_state();
    let allowed = environment(&state, "allowed").await;
    let other = environment(&state, "other").await;
    let agent = delegate(&state, &EVERY_OPERATION, vec![environment_id(&allowed)]);
    for (path, extra) in [("/vms/create", json!({})), ("/run", json!({"command": "id"}))] {
        let mut body = extra.clone();
        body["environment"] = other.clone();
        assert_eq!(
            agent.call(Method::POST, path, Some(body)).await.0,
            StatusCode::FORBIDDEN
        );
        let mut body = extra;
        body["environment"] = allowed.clone();
        body["environment"]["revision_id"] = capsem_crypto::uuid_v4().to_string().into();
        assert_eq!(agent.call(Method::POST, path, Some(body)).await.0, StatusCode::CONFLICT);
    }
    let operator = crate::tests::operator_actor();
    let request: ProvisionRequest = serde_json::from_value(json!({"environment": allowed})).unwrap();
    assert!(authorize_create(&operator, &state, &request).await.unwrap().is_none());
    let headers =
        axum::http::HeaderMap::from_iter([(axum::http::header::AUTHORIZATION, agent.bearer.parse().unwrap())]);
    let actor = state.caller_authority.authenticate_gateway(&headers).unwrap();
    let owner = authorize_create(&actor, &state, &request).await.unwrap().unwrap();
    assert!(Arc::ptr_eq(&owner, &agent.grant));
}

#[tokio::test]
async fn launch_requires_the_launch_and_execute_operations() {
    let state = make_test_state();
    let allowed = environment(&state, "allowed").await;
    let ids = vec![environment_id(&allowed)];
    let without_launch = delegate(
        &state,
        &[AgentOperation::Inspect, AgentOperation::ManageOwnedSessions],
        ids.clone(),
    );
    let create = json!({"environment": allowed.clone()});
    assert_eq!(
        without_launch.call(Method::POST, "/vms/create", Some(create)).await.0,
        StatusCode::FORBIDDEN
    );
    let without_execute = delegate(&state, &[AgentOperation::Launch], ids);
    let run = json!({"command": "id", "environment": allowed});
    assert_eq!(
        without_execute.call(Method::POST, "/run", Some(run)).await.0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn inventory_and_vm_routes_cover_only_launched_vms() {
    let state = make_test_state();
    let allowed = environment(&state, "allowed").await;
    let ids = vec![environment_id(&allowed)];
    let agent = delegate(&state, &EVERY_OPERATION, ids.clone());
    let sibling = delegate(&state, &EVERY_OPERATION, ids);
    let (own, _own_dir) = agent.launched(&state);
    let (other, _other_dir) = sibling.launched(&state);
    let operators = capsem_crypto::uuid_v4().to_string();
    let dir = tempfile::tempdir().unwrap();
    insert_fake_instance_with_session_dir(&state, &operators, std::process::id(), dir.path().to_owned());

    let (status, listed) = agent.call(Method::GET, "/vms/list", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Vec<_> = listed["sandboxes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|vm| &vm["id"])
        .collect();
    assert_eq!(listed, [&json!(own)]);
    assert_eq!(
        agent.call(Method::GET, &format!("/vms/{own}/logs"), None).await.0,
        StatusCode::OK
    );
    let readiness = |intent: &str| format!("/vms/{own}/readiness?intent={intent}");
    assert_eq!(
        agent.call(Method::GET, &readiness("start"), None).await.0,
        StatusCode::OK
    );
    for intent in ["clone", "fork"] {
        assert_eq!(
            agent.call(Method::GET, &readiness(intent), None).await.0,
            StatusCode::FORBIDDEN
        );
    }
    for target in [
        &other,
        &operators,
        &own.to_uppercase(),
        &capsem_crypto::uuid_v4().to_string(),
    ] {
        for (method, suffix) in [
            (Method::GET, "info"),
            (Method::GET, "logs"),
            (Method::GET, "timeline"),
            (Method::GET, "history"),
            (Method::GET, "stats/summary"),
            (Method::GET, "stats/detail"),
            (Method::GET, "container"),
            (Method::GET, "readiness?intent=start"),
            (Method::GET, "files/list"),
            (Method::GET, "files/content?path=x"),
            (Method::POST, "files/content?path=x"),
            (Method::POST, "start"),
            (Method::POST, "resume"),
            (Method::POST, "pause"),
            (Method::POST, "stop"),
            (Method::POST, "save"),
            (Method::DELETE, "delete"),
        ] {
            let (status, _) = agent
                .call(method.clone(), &format!("/vms/{target}/{suffix}"), None)
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {target} {suffix}");
        }
        let exec = agent
            .call(
                Method::POST,
                &format!("/vms/{target}/exec"),
                Some(json!({"command": "id"})),
            )
            .await;
        assert_eq!(exec.0, StatusCode::FORBIDDEN);
    }
    assert_eq!(state.instances.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn vm_management_ends_with_the_grant_and_needs_its_own_operation() {
    let state = make_test_state();
    let allowed = environment(&state, "allowed").await;
    let ids = vec![environment_id(&allowed)];
    let launch_only = delegate(&state, &[AgentOperation::Launch], ids.clone());
    let (unmanaged, _unmanaged_dir) = launch_only.launched(&state);
    for path in ["/vms/list".to_owned(), format!("/vms/{unmanaged}/logs")] {
        assert_eq!(
            launch_only.call(Method::GET, &path, None).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let agent = delegate(&state, &EVERY_OPERATION, ids.clone());
    let (own, _own_dir) = agent.launched(&state);
    let logs = format!("/vms/{own}/logs");
    assert_eq!(agent.call(Method::GET, &logs, None).await.0, StatusCode::OK);
    state.caller_authority.agents.revoke(agent.grant.id()).unwrap();
    for path in [logs.as_str(), "/vms/list", "/agent-access/list"] {
        assert_eq!(agent.call(Method::GET, path, None).await.0, StatusCode::UNAUTHORIZED);
    }
    let brief = delegate_for(&state, &EVERY_OPERATION, ids, Duration::from_millis(200));
    let (short, _short_dir) = brief.launched(&state);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        brief.call(Method::GET, &format!("/vms/{short}/logs"), None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert!(
        state.instances.lock().unwrap().contains_key(&own),
        "revocation keeps the VM for its operator"
    );
}

#[tokio::test]
async fn access_listing_shows_a_delegate_only_itself() {
    let state = make_test_state();
    let first = delegate(&state, &[AgentOperation::Discover], vec![]);
    let second = delegate(&state, &[AgentOperation::Discover], vec![]);
    let (status, own) = first.call(Method::GET, "/agent-access/list", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(own["access"].as_array().unwrap().len(), 1);
    assert_eq!(own["access"][0]["id"], first.grant.id().to_string());
    assert!(!own.to_string().contains(&"11".repeat(32)));
    state.caller_authority.agents.revoke(second.grant.id()).unwrap();
    let app = crate::router_runtime::build_service_router(Arc::clone(&state));
    let (status, all) = route_request(app, Method::GET, "/agent-access/list", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(all["access"].as_array().unwrap().len(), 1, "revoked access is not live");
}

#[tokio::test]
async fn the_ledger_names_the_grant_that_launched_a_vm() {
    let state = make_test_state();
    let allowed = environment(&state, "allowed").await;
    let agent = delegate(&state, &[AgentOperation::Launch], vec![environment_id(&allowed)]);
    let _reservation = agent.grant.reserve_launch("launched".into(), |_| true).unwrap();
    for id in ["launched", "by-operator"] {
        state.record_host_session_created(id, Default::default()).await.unwrap();
    }
    let events = state.host_ledger.host_events().await.unwrap();
    let actor = |id: &str| {
        let event = events
            .iter()
            .find(|event| event.kind == HostEventKind::SessionCreated && event.session_id.as_deref() == Some(id));
        event.unwrap().actor.clone()
    };
    assert_eq!(actor("launched"), format!("agent:{}", agent.grant.id()));
    assert_eq!(actor("by-operator"), "service");
}

mod proposals;
