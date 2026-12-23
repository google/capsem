//! A change proposal finds its requesting VM from the grant, never the body.
use super::*;

fn bind(state: &ServiceState, session: &str, environment: &Value) {
    let reference = capsem_logger::events::EnvironmentRevisionParent {
        environment_id: environment_id(environment),
        revision_id: environment["revision_id"].as_str().unwrap().into(),
    };
    let mut binding = crate::environment_launch::EnvironmentBinding::starting(reference, "acknowledged".into());
    binding.acknowledged = true;
    state.instances.lock().unwrap().get_mut(session).unwrap().environment = Some(binding);
}

async fn propose(agent: &Delegate, environment: &Value, extra: Option<(&str, Value)>) -> StatusCode {
    let mut body = json!({
        "request_id": capsem_crypto::uuid_v4().to_string(), "base_revision_id": environment["revision_id"],
        "specification": {"name": "allowed", "variables": {"EDITOR": "nano"}}, "reason": "use nano",
    });
    if let Some((field, value)) = extra {
        body[field] = value;
    }
    let path = format!("/environments/{}/changes", environment_id(environment));
    agent.call(Method::POST, &path, Some(body)).await.0
}

#[tokio::test]
async fn a_launched_vm_can_propose_only_through_its_own_live_grant() {
    let state = make_test_state();
    let allowed = environment(&state, "allowed").await;
    let other = environment(&state, "other").await;
    let ids = vec![environment_id(&allowed), environment_id(&other)];
    let owner = delegate(&state, &EVERY_OPERATION, ids.clone());
    let (session, _dir) = owner.launched(&state);
    bind(&state, &session, &allowed);
    let generation = state.instances.lock().unwrap()[&session].generation.to_string();
    let named = json!({"session_id": session, "generation": generation});
    assert_ne!(
        propose(&owner, &allowed, Some(("requesting_sandbox", named.clone()))).await,
        StatusCode::OK,
        "the request may not name its target"
    );
    assert_eq!(propose(&owner, &allowed, None).await, StatusCode::OK);
    assert_eq!(
        propose(&owner, &other, None).await,
        StatusCode::FORBIDDEN,
        "no launched VM uses this environment"
    );

    let sibling = delegate(&state, &EVERY_OPERATION, ids.clone());
    assert_eq!(propose(&sibling, &allowed, None).await, StatusCode::FORBIDDEN);
    let silent = delegate(
        &state,
        &[AgentOperation::Launch, AgentOperation::ManageOwnedSessions],
        ids.clone(),
    );
    let (unable, _unable_dir) = silent.launched(&state);
    bind(&state, &unable, &allowed);
    assert_eq!(propose(&silent, &allowed, None).await, StatusCode::FORBIDDEN);

    let (second, _second_dir) = owner.launched(&state);
    bind(&state, &second, &allowed);
    assert_eq!(
        propose(&owner, &allowed, None).await,
        StatusCode::FORBIDDEN,
        "two matching VMs are ambiguous"
    );
    state.instances.lock().unwrap().remove(&second);
    assert_eq!(propose(&owner, &allowed, None).await, StatusCode::OK);
    state.caller_authority.agents.revoke(owner.grant.id()).unwrap();
    assert_eq!(propose(&owner, &allowed, None).await, StatusCode::UNAUTHORIZED);

    let brief = delegate_for(&state, &EVERY_OPERATION, ids, Duration::from_millis(400));
    let (expiring, _expiring_dir) = brief.launched(&state);
    bind(&state, &expiring, &allowed);
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(propose(&brief, &allowed, None).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_grant_follows_only_the_requests_it_made() {
    let state = make_test_state();
    let allowed = environment(&state, "allowed").await;
    let ids = vec![environment_id(&allowed)];
    let owner = delegate(&state, &EVERY_OPERATION, ids.clone());
    let (session, _dir) = owner.launched(&state);
    bind(&state, &session, &allowed);
    let id = capsem_crypto::uuid_v4().to_string();
    let body = json!({
        "request_id": id, "base_revision_id": allowed["revision_id"], "reason": "use nano",
        "specification": {"name": "allowed", "variables": {"EDITOR": "nano"}},
    });
    let path = format!("/environments/{}/changes", ids[0]);
    let (status, receipt) = owner.call(Method::POST, &path, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    let own = format!("/requests/{id}/status");
    assert_eq!(owner.call(Method::GET, &own, None).await, (StatusCode::OK, receipt));
    // The full review and everyone's list stay with the operator.
    for path in [format!("/requests/{id}/info"), "/requests/list".into()] {
        assert_eq!(owner.call(Method::GET, &path, None).await.0, StatusCode::FORBIDDEN);
    }

    let sibling = delegate(&state, &EVERY_OPERATION, ids.clone());
    let foreign = sibling.call(Method::GET, &own, None).await;
    let unknown = format!("/requests/{}/status", capsem_crypto::uuid_v4());
    assert_eq!(foreign.0, StatusCode::FORBIDDEN);
    assert_eq!(foreign.1["code"], "scope_denied");
    assert_eq!(
        sibling.call(Method::GET, &unknown, None).await,
        foreign,
        "a refusal must not reveal that a request exists"
    );
    let silent = delegate(&state, &[AgentOperation::Inspect, AgentOperation::CancelOwn], ids);
    assert_eq!(silent.call(Method::GET, &own, None).await.0, StatusCode::FORBIDDEN);

    state.caller_authority.agents.revoke(owner.grant.id()).unwrap();
    assert_eq!(owner.call(Method::GET, &own, None).await.0, StatusCode::UNAUTHORIZED);
}
