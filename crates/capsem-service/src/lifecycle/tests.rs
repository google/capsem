use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Barrier,
};

#[test]
fn concurrent_launches_remain_independent_and_refusal_preserves_admission() {
    let lifecycle = VmLifecycle::default();
    let first = lifecycle.admit().unwrap();
    let second = lifecycle.admit().unwrap();
    assert_eq!(
        lifecycle.begin_restart(|| panic!("must refuse before querying instances")),
        Err(RestartDenied::LaunchInProgress)
    );
    drop(first);
    assert_eq!(lifecycle.begin_restart(|| false), Err(RestartDenied::LaunchInProgress));
    drop(second);
    assert!(lifecycle.admit().is_ok());
    assert_eq!(lifecycle.begin_restart(|| true), Err(RestartDenied::ActiveVms));
    assert!(lifecycle.admit().is_ok());
    lifecycle.begin_restart(|| false).unwrap();
    assert!(matches!(lifecycle.admit(), Err(RestartDenied::AlreadyRequested)));
    assert_eq!(
        lifecycle.begin_restart(|| panic!("do not recheck after acceptance")),
        Err(RestartDenied::AlreadyRequested)
    );
}

#[test]
fn registration_remains_excluded_until_the_worker_publishes_its_instance() {
    let lifecycle = VmLifecycle::default();
    let active = AtomicBool::new(false);
    let launched = Barrier::new(2);
    let register = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _permit = lifecycle.admit().unwrap();
            launched.wait();
            register.wait();
            active.store(true, Ordering::SeqCst);
        });
        launched.wait();
        assert_eq!(
            lifecycle.begin_restart(|| active.load(Ordering::SeqCst)),
            Err(RestartDenied::LaunchInProgress)
        );
        register.wait();
    });
    assert_eq!(
        lifecycle.begin_restart(|| active.load(Ordering::SeqCst)),
        Err(RestartDenied::ActiveVms)
    );
}

#[tokio::test]
async fn cancelled_request_cannot_release_a_blocking_workers_launch_permit() {
    let lifecycle = Arc::new(VmLifecycle::default());
    let active = Arc::new(AtomicBool::new(false));
    let (started, observed) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel();
    let (finished, complete) = tokio::sync::oneshot::channel();
    let request = tokio::spawn({
        let lifecycle = lifecycle.clone();
        let active = active.clone();
        async move {
            tokio::task::spawn_blocking(move || {
                let permit = lifecycle.admit().unwrap();
                started.send(()).unwrap();
                released.recv().unwrap();
                active.store(true, Ordering::SeqCst);
                drop(permit);
                finished.send(()).unwrap();
            })
            .await
            .unwrap();
        }
    });
    observed.await.unwrap();
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    let denied = lifecycle.begin_restart(|| active.load(Ordering::SeqCst));
    release.send(()).unwrap();
    complete.await.unwrap();
    assert_eq!(denied, Err(RestartDenied::LaunchInProgress));
    assert_eq!(
        lifecycle.begin_restart(|| active.load(Ordering::SeqCst)),
        Err(RestartDenied::ActiveVms)
    );
}

#[test]
fn typed_denials_explain_the_required_action() {
    for (reason, message) in [
        (RestartDenied::LaunchInProgress, "a VM launch is in progress"),
        (
            RestartDenied::ActiveVms,
            "stop all active VMs before restarting the service",
        ),
        (
            RestartDenied::AlreadyRequested,
            "service restart has already been requested",
        ),
    ] {
        assert_eq!(reason.to_string(), message);
    }
}

#[tokio::test]
async fn shutdown_seals_admission_and_joins_previously_admitted_workers() {
    let lifecycle = Arc::new(VmLifecycle::default());
    let first = lifecycle.admit().unwrap();
    let second = lifecycle.admit().unwrap();
    lifecycle.begin_shutdown();
    assert!(matches!(lifecycle.admit(), Err(RestartDenied::AlreadyRequested)));
    let drained = {
        let lifecycle = lifecycle.clone();
        tokio::spawn(async move { lifecycle.wait_for_launches().await })
    };
    tokio::task::yield_now().await;
    assert!(!drained.is_finished());
    drop(first);
    tokio::task::yield_now().await;
    assert!(!drained.is_finished(), "one launch is still owned");
    drop(second);
    tokio::time::timeout(std::time::Duration::from_secs(1), drained)
        .await
        .unwrap()
        .unwrap();
    lifecycle.begin_shutdown();
    lifecycle.wait_for_launches().await;
    assert!(matches!(lifecycle.admit(), Err(RestartDenied::AlreadyRequested)));
}

#[tokio::test]
async fn shutdown_drain_observes_launch_completion_before_it_starts_waiting() {
    let lifecycle = VmLifecycle::default();
    let worker = lifecycle.admit().unwrap();
    lifecycle.begin_shutdown();
    drop(worker);
    tokio::time::timeout(std::time::Duration::from_secs(1), lifecycle.wait_for_launches())
        .await
        .unwrap();
}

#[test]
fn a_launch_holds_its_name_and_place_until_it_ends() {
    let lifecycle = VmLifecycle::default();
    let none = Vec::new;
    let first = lifecycle.reserve_slot("a", Some("box"), 2, none).unwrap();
    assert_eq!(
        lifecycle.reserve_slot("a", None, 2, none).unwrap_err(),
        SlotDenied::Id("a".into())
    );
    assert_eq!(
        lifecycle.reserve_slot("b", Some("box"), 2, none).unwrap_err(),
        SlotDenied::Name("box".into())
    );
    // Registered and still launching: one VM, not two.
    let second = lifecycle
        .reserve_slot("b", Some("other"), 2, || vec!["a".into()])
        .unwrap();
    assert_eq!(
        lifecycle.reserve_slot("c", None, 2, none).unwrap_err(),
        SlotDenied::Full(2)
    );
    drop((first, second));
    assert!(lifecycle.reserve_slot("c", Some("box"), 2, || vec!["d".into()]).is_ok());
}

#[test]
fn generation_slots_dedup_same_generation_and_separate_replaced_generations() {
    let lifecycle = VmLifecycle::default();
    let g1 = uuid::Uuid::from_u128(1);
    let g2 = uuid::Uuid::from_u128(2);

    // Direct limit = 1 check: an evicted live generation blocks any second launch.
    assert_eq!(
        lifecycle
            .reserve_slot_for_generation("vm-b", Some(g2), None, 1, || vec![("vm-a".into(), Some(g1))])
            .unwrap_err(),
        SlotDenied::Full(1)
    );

    // Same (id, g1) present in both starting and active counts once, not twice.
    let first = lifecycle
        .reserve_slot_for_generation("vm-a", Some(g1), Some("box"), 2, Vec::new)
        .unwrap();
    let second = lifecycle
        .reserve_slot_for_generation("vm-b", Some(g2), Some("peer"), 2, || vec![("vm-a".into(), Some(g1))])
        .unwrap();
    assert_eq!(
        lifecycle
            .reserve_slot_for_generation("vm-c", None, None, 2, || {
                vec![("vm-a".into(), Some(g1)), ("vm-b".into(), Some(g2))]
            })
            .unwrap_err(),
        SlotDenied::Full(2)
    );
    drop(second);

    // Older evicted generation (vm-a, g1) still unconfirmed does not absorb a new (vm-a, g2).
    drop(first);
    let replaced = lifecycle
        .reserve_slot_for_generation("vm-a", Some(g2), None, 2, || vec![("vm-a".into(), Some(g1))])
        .unwrap();
    assert_eq!(
        lifecycle
            .reserve_slot_for_generation("vm-c", None, None, 2, || vec![("vm-a".into(), Some(g1))])
            .unwrap_err(),
        SlotDenied::Full(2)
    );
    drop(replaced);
}
