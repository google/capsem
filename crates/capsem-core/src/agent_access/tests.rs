use super::*;
use capsem_api::{AgentOperation, AgentSessionScope};
use std::time::{Duration, Instant};

fn scope() -> AgentAccessScope {
    AgentAccessScope::new(
        vec![AgentOperation::Inspect, AgentOperation::Execute],
        vec![],
        vec![AgentSessionScope::new(
            "11111111-1111-4111-8111-111111111111".into(),
            "22222222-2222-4222-8222-222222222222".into(),
        )
        .unwrap()],
    )
    .unwrap()
}
fn clock() -> LeaseClock {
    LeaseClock::new(1000, Instant::now())
}
fn pending(registry: &Registry, id: Uuid, cap: &Capability, at: LeaseClock) -> Admission {
    match registry
        .reserve(id, cap, scope(), Duration::from_secs(10), || Some(at))
        .unwrap()
    {
        Reservation::New(admission) => admission,
        _ => panic!("expected new admission"),
    }
}

#[test]
fn delegated_registry_requires_audit_commit_and_exact_retry_intent() {
    let registry = Registry::new(2, 4).unwrap();
    let id = capsem_crypto::uuid_v4();
    let cap = Capability::from_bytes([19; 32]);
    let at = clock();
    let admission = pending(&registry, id, &cap, at);
    assert!(registry.authenticate(id, &cap, || Some(at)).is_err());
    assert!(matches!(
        registry.reserve(id, &cap, scope(), Duration::from_secs(10), || Some(at)),
        Err(Failure::Pending)
    ));
    let grant = admission.commit(|| Some(at)).unwrap();
    assert_eq!(grant.id(), id);
    assert!(grant.authorizes_session(
        AgentOperation::Execute,
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
        || Some(at)
    ));
    assert!(!grant.authorizes_session(
        AgentOperation::Execute,
        "11111111-1111-4111-8111-111111111111",
        "33333333-3333-4333-8333-333333333333",
        || Some(at)
    ));
    assert!(!grant.authorizes_operation(AgentOperation::Launch, || Some(at)));
    let retry = registry
        .reserve(id, &cap, scope(), Duration::from_secs(10), || Some(at))
        .unwrap();
    let Reservation::Existing(retry) = retry else {
        panic!("retry must reuse authority")
    };
    assert!(Arc::ptr_eq(&grant, &retry));
    assert!(matches!(
        registry.reserve(id, &cap, scope(), Duration::from_secs(11), || Some(at)),
        Err(Failure::Conflict)
    ));
    let changed = AgentAccessScope::new(vec![AgentOperation::Discover], vec![], vec![]).unwrap();
    assert!(matches!(
        registry.reserve(id, &cap, changed, Duration::from_secs(10), || Some(at)),
        Err(Failure::Conflict)
    ));
    let wrong = Capability::from_bytes([20; 32]);
    assert!(matches!(
        registry.reserve(id, &wrong, scope(), Duration::from_secs(10), || Some(at)),
        Err(Failure::Forbidden)
    ));
    assert!(registry.authenticate(id, &wrong, || Some(at)).is_err());
    assert!(registry
        .authenticate(capsem_crypto::uuid_v4(), &cap, || Some(at))
        .is_err());
}

#[test]
fn delegated_registry_revokes_pending_and_live_grants_without_losing_attribution() {
    let registry = Registry::new(2, 4).unwrap();
    let cap = Capability::from_bytes([21; 32]);
    let at = clock();
    let id = capsem_crypto::uuid_v4();
    let admission = pending(&registry, id, &cap, at);
    assert!(registry.revoke(id).unwrap());
    assert!(admission.commit(|| Some(at)).is_err());
    assert!(registry.recognizes(id, &cap).unwrap());
    assert!(!registry.revoke(id).unwrap());
    let live_id = capsem_crypto::uuid_v4();
    let grant = pending(&registry, live_id, &cap, at).commit(|| Some(at)).unwrap();
    assert!(registry.revoke(live_id).unwrap());
    assert!(!grant.is_live(|| Some(at)));
    assert!(registry.authenticate(live_id, &cap, || Some(at)).is_err());
    assert!(registry.recognizes(live_id, &cap).unwrap());
    assert!(!registry.recognizes(live_id, &Capability::from_bytes([22; 32])).unwrap());
}

#[test]
fn delegated_registry_aborts_dropped_admission_and_expires_during_audit() {
    let registry = Registry::new(1, 4).unwrap();
    let cap = Capability::from_bytes([23; 32]);
    let at = clock();
    let id = capsem_crypto::uuid_v4();
    drop(pending(&registry, id, &cap, at));
    assert!(registry.authenticate(id, &cap, || Some(at)).is_err());
    assert!(matches!(
        registry.reserve(id, &cap, scope(), Duration::from_secs(10), || Some(at)),
        Err(Failure::Closed)
    ));
    let id = capsem_crypto::uuid_v4();
    let admission = pending(&registry, id, &cap, at);
    assert!(admission
        .commit(|| Some(LeaseClock::new(11000, Instant::now())))
        .is_err());
    assert!(registry.authenticate(id, &cap, || Some(at)).is_err());
}

#[test]
fn delegated_registry_bounds_pending_active_and_tombstone_capacity() {
    assert!(Registry::new(0, 2).is_err());
    assert!(Registry::new(3, 2).is_err());
    let registry = Registry::new(1, 2).unwrap();
    let cap = Capability::from_bytes([24; 32]);
    let at = clock();
    let first = capsem_crypto::uuid_v4();
    let admission = pending(&registry, first, &cap, at);
    assert!(matches!(
        registry.reserve(capsem_crypto::uuid_v4(), &cap, scope(), Duration::from_secs(10), || {
            Some(at)
        }),
        Err(Failure::Capacity)
    ));
    drop(admission);
    let second = capsem_crypto::uuid_v4();
    let grant = pending(&registry, second, &cap, at).commit(|| Some(at)).unwrap();
    assert!(registry.revoke(second).unwrap());
    assert!(!grant.is_live(|| Some(at)));
    assert!(matches!(
        registry.reserve(capsem_crypto::uuid_v4(), &cap, scope(), Duration::from_secs(10), || {
            Some(at)
        }),
        Err(Failure::Capacity)
    ));
}

#[test]
fn delegated_registry_restart_revokes_outstanding_proofs_and_expiry_never_revives() {
    let cap = Capability::from_bytes([25; 32]);
    let id = capsem_crypto::uuid_v4();
    let at = clock();
    let registry = Registry::new(1, 2).unwrap();
    let grant = pending(&registry, id, &cap, at).commit(|| Some(at)).unwrap();
    drop(registry);
    assert!(!grant.is_live(|| Some(at)));
    let fresh = Registry::new(1, 2).unwrap();
    assert!(fresh.authenticate(id, &cap, || Some(at)).is_err());
    let new_id = capsem_crypto::uuid_v4();
    let grant = pending(&fresh, new_id, &cap, at).commit(|| Some(at)).unwrap();
    assert!(fresh
        .authenticate(new_id, &cap, || Some(LeaseClock::new(11000, Instant::now())))
        .is_err());
    assert!(!grant.is_live(|| Some(at)));
    assert!(fresh.recognizes(new_id, &cap).unwrap());
}

#[test]
fn delegated_registry_revocation_during_clock_check_cannot_return_a_live_proof() {
    let registry = Registry::new(1, 2).unwrap();
    let cap = Capability::from_bytes([26; 32]);
    let at = clock();
    let grant = pending(&registry, capsem_crypto::uuid_v4(), &cap, at)
        .commit(|| Some(at))
        .unwrap();
    // A concurrent revoke can arrive while the lease's clock is sampled.
    assert!(!grant.is_live(|| {
        grant.cancel.cancel();
        Some(at)
    }));
}

#[test]
fn delegated_registry_expires_capacity_and_fails_closed_on_clock_unavailability() {
    let registry = Registry::new(1, 4).unwrap();
    let cap = Capability::from_bytes([27; 32]);
    let at = clock();
    assert!(matches!(
        registry.reserve(Uuid::nil(), &cap, scope(), Duration::from_secs(10), || Some(at)),
        Err(Failure::Invalid)
    ));
    assert!(matches!(
        registry.reserve(
            capsem_crypto::uuid_v4(),
            &cap,
            scope(),
            Duration::from_secs(86401),
            || Some(at)
        ),
        Err(Failure::Invalid)
    ));
    assert!(matches!(
        registry.reserve(capsem_crypto::uuid_v4(), &cap, scope(), Duration::from_secs(10), || {
            None
        }),
        Err(Failure::Unavailable)
    ));
    let old = pending(&registry, capsem_crypto::uuid_v4(), &cap, at)
        .commit(|| Some(at))
        .unwrap();
    registry
        .expire(|| Some(LeaseClock::new(11000, Instant::now())))
        .unwrap();
    assert!(!old.is_live(|| Some(at)));
    let fresh_clock = LeaseClock::new(12000, Instant::now());
    let fresh = pending(&registry, capsem_crypto::uuid_v4(), &cap, fresh_clock)
        .commit(|| Some(fresh_clock))
        .unwrap();
    assert!(!fresh.is_live(|| None));
    assert!(!fresh.is_live(|| Some(fresh_clock)));
}

const LAUNCHED: &str = "44444444-4444-4444-8444-444444444444";
const GENERATION: &str = "55555555-5555-4555-8555-555555555555";

fn launching_grant(registry: &Registry, operations: Vec<AgentOperation>, at: LeaseClock) -> Arc<Grant> {
    let id = capsem_crypto::uuid_v4();
    let scope = AgentAccessScope::new(operations, vec!["66666666-6666-4666-8666-666666666666".into()], vec![]).unwrap();
    let Reservation::New(admission) = registry
        .reserve(
            id,
            &Capability::from_bytes([9; 32]),
            scope,
            Duration::from_secs(10),
            || Some(at),
        )
        .unwrap()
    else {
        panic!("new admission");
    };
    admission.commit(|| Some(at)).unwrap()
}

#[test]
fn launched_vms_belong_to_one_grant_across_generations() {
    let registry = Registry::new(4, 4).unwrap();
    let at = clock();
    let all = vec![
        AgentOperation::Launch,
        AgentOperation::ManageOwnedSessions,
        AgentOperation::Execute,
    ];
    let owner = launching_grant(&registry, all.clone(), at);
    let sibling = launching_grant(&registry, all, at);
    assert!(!owner.manages(LAUNCHED, || Some(at)));
    owner
        .reserve_launch(LAUNCHED.into(), |_| true)
        .unwrap()
        .settle(|| Some(at))
        .unwrap();
    assert!(owner.manages(LAUNCHED, || Some(at)));
    for generation in [GENERATION, "77777777-7777-4777-8777-777777777777"] {
        assert!(owner.authorizes_session(AgentOperation::Execute, LAUNCHED, generation, || Some(at)));
    }
    assert!(!sibling.manages(LAUNCHED, || Some(at)));
    assert!(!sibling.authorizes_session(AgentOperation::Execute, LAUNCHED, GENERATION, || Some(at)));
    registry.revoke(owner.id()).unwrap();
    assert!(!owner.manages(LAUNCHED, || Some(at)));
}

#[test]
fn launching_a_vm_never_implies_an_operation_the_grant_lacks() {
    let registry = Registry::new(4, 4).unwrap();
    let at = clock();
    let grant = launching_grant(&registry, vec![AgentOperation::Launch], at);
    grant
        .reserve_launch(LAUNCHED.into(), |_| true)
        .unwrap()
        .settle(|| Some(at))
        .unwrap();
    assert!(!grant.manages(LAUNCHED, || Some(at)));
    for operation in [
        AgentOperation::Discover,
        AgentOperation::Inspect,
        AgentOperation::Propose,
        AgentOperation::CancelOwn,
        AgentOperation::Execute,
        AgentOperation::Launch,
        AgentOperation::ManageOwnedSessions,
    ] {
        assert!(!grant.authorizes_session(operation, LAUNCHED, GENERATION, || Some(at)));
    }
}

#[test]
fn explicit_bindings_do_not_become_managed_sessions() {
    let registry = Registry::new(1, 1).unwrap();
    let at = clock();
    let session = "11111111-1111-4111-8111-111111111111";
    let generation = "22222222-2222-4222-8222-222222222222";
    let scope = AgentAccessScope::new(
        vec![AgentOperation::ManageOwnedSessions],
        vec![],
        vec![AgentSessionScope::new(session.into(), generation.into()).unwrap()],
    )
    .unwrap();
    let Reservation::New(admission) = registry
        .reserve(
            capsem_crypto::uuid_v4(),
            &Capability::from_bytes([9; 32]),
            scope,
            Duration::from_secs(10),
            || Some(at),
        )
        .unwrap()
    else {
        panic!("new admission");
    };
    let grant = admission.commit(|| Some(at)).unwrap();
    assert!(!grant.manages(session, || Some(at)));
}

#[test]
fn abandoned_or_outlived_launches_leave_no_ownership() {
    let registry = Registry::new(1, 1).unwrap();
    let at = clock();
    let grant = launching_grant(
        &registry,
        vec![AgentOperation::Launch, AgentOperation::ManageOwnedSessions],
        at,
    );
    drop(grant.reserve_launch(LAUNCHED.into(), |_| true).unwrap());
    assert!(!grant.manages(LAUNCHED, || Some(at)));
    let reservation = grant.reserve_launch(LAUNCHED.into(), |_| true).unwrap();
    assert!(matches!(
        grant.reserve_launch(LAUNCHED.into(), |_| true),
        Err(Failure::Conflict)
    ));
    registry.revoke(grant.id()).unwrap();
    assert!(matches!(reservation.settle(|| Some(at)), Err(Failure::Closed)));
    assert!(grant.launched.lock().unwrap().is_empty());
}

#[test]
fn a_full_grant_forgets_only_ended_vms() {
    let registry = Registry::new(1, 1).unwrap();
    let at = clock();
    let grant = launching_grant(&registry, vec![AgentOperation::Launch], at);
    let starting = grant.reserve_launch("starting".into(), |_| true).unwrap();
    for index in 1..capsem_proto::AGENT_ACCESS_MAX_SESSION_BINDINGS {
        grant
            .reserve_launch(format!("vm-{index}"), |_| true)
            .unwrap()
            .settle(|| Some(at))
            .unwrap();
    }
    assert!(matches!(
        grant.reserve_launch("next".into(), |_| true),
        Err(Failure::Capacity)
    ));
    grant.reserve_launch("next".into(), |id| id != "vm-1").unwrap();
    assert!(grant.launched("starting") && grant.launched("vm-2") && !grant.launched("vm-1"));
    drop(starting);
}

#[test]
fn live_grants_exclude_revoked_and_expired_authority() {
    let registry = Registry::new(4, 4).unwrap();
    let at = clock();
    let kept = launching_grant(&registry, vec![AgentOperation::Launch], at);
    let revoked = launching_grant(&registry, vec![AgentOperation::Launch], at);
    registry.revoke(revoked.id()).unwrap();
    let live = registry.live(|| Some(at)).unwrap();
    assert_eq!(live.iter().map(|grant| grant.id()).collect::<Vec<_>>(), [kept.id()]);
    let later = LeaseClock::new(12_000, Instant::now() + Duration::from_secs(11));
    assert!(registry.live(|| Some(later)).unwrap().is_empty());
}
