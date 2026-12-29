use super::*;
use std::sync::Arc;
use std::time::Duration;

fn concurrent_lifecycle() -> VmLifecycle {
    VmLifecycle {
        exclusive_starts: super::super::ExclusiveStarts(false),
        ..VmLifecycle::default()
    }
}

async fn wait_for_waiter(lifecycle: &VmLifecycle, id: &str, task: &tokio::task::JoinHandle<()>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while lifecycle.vms.strong_count(id) < 2 {
            assert!(!task.is_finished(), "task finished before contending on {id}'s lock");
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("task never reached the VM lock");
}

#[test]
fn starts_are_exclusive_only_on_macos() {
    assert_eq!(VmLifecycle::default().starts_are_exclusive(), cfg!(target_os = "macos"));
}

#[tokio::test]
async fn different_vms_start_together_while_one_vm_excludes_itself() {
    let lifecycle = concurrent_lifecycle();
    let a = lifecycle.start("a").await;
    let b = tokio::time::timeout(Duration::from_secs(2), lifecycle.start("b"))
        .await
        .expect("b must not wait for a");
    assert!(
        lifecycle.vms.of("a").try_write().is_err(),
        "two starts of the same VM must exclude each other"
    );
    assert!(lifecycle.try_idle("a").is_none());
    assert!(lifecycle.try_idle("b").is_none());
    assert!(lifecycle.try_idle("c").is_some());
    assert!(lifecycle.vz.try_write().is_err());
    drop((a, b));
    assert!(lifecycle.try_idle("a").is_some());
    assert!(lifecycle.vz.try_write().is_ok());
}

#[tokio::test]
async fn share_excludes_only_the_vms_it_lists() {
    let lifecycle = concurrent_lifecycle();
    let guard = lifecycle.share(&["b", "a", "a"]).await;
    assert_eq!(guard.locked_ids(), Some(&["a".to_owned(), "b".to_owned()][..]));
    let c = tokio::time::timeout(Duration::from_secs(2), lifecycle.start("c"))
        .await
        .expect("c must not wait for a or b");
    assert!(lifecycle.try_idle("a").is_some());
    assert!(
        lifecycle.vms.of("a").try_write().is_err(),
        "start(a) must wait for share([a, b])"
    );
    drop((guard, c));
    let _started_a = tokio::time::timeout(Duration::from_secs(2), lifecycle.start("a"))
        .await
        .expect("start(a) must proceed after share releases");
}

#[tokio::test]
async fn exclusive_mode_blocks_sibling_starts_and_returns_no_locked_ids() {
    let lifecycle = VmLifecycle::with_exclusive_starts();
    let start_a = lifecycle.start("a").await;
    assert!(lifecycle.try_idle("a").is_some());
    assert!(
        lifecycle.vz.try_write().is_err(),
        "macOS mode must serialize sibling starts via vz"
    );
    assert_eq!(
        lifecycle.vms.len(),
        0,
        "macOS exclusive mode must not allocate per-VM lock entries"
    );
    drop(start_a);
    assert_eq!(lifecycle.share(&["a", "b"]).await.locked_ids(), None);
}

#[tokio::test]
async fn a_queued_operation_on_a_starting_vm_does_not_hold_the_service_lock() {
    let lifecycle = Arc::new(concurrent_lifecycle());
    // Hold the VM lock directly without holding `vz` so a reversed lock order
    // inside `share()` would acquire `vz.read()` and block `vz.try_write()`.
    let held_vm = lifecycle.vms.of("a").write_owned().await;
    let waiter = tokio::spawn({
        let lifecycle = Arc::clone(&lifecycle);
        async move {
            let _guard = lifecycle.share(&["a"]).await;
        }
    });
    wait_for_waiter(&lifecycle, "a", &waiter).await;
    assert!(
        lifecycle.vz.try_write().is_ok(),
        "share() must acquire VM locks before vz so a queued operation does not hold vz"
    );
    drop(held_vm);
    tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("queued share() did not finish")
        .unwrap();
}

#[tokio::test]
async fn a_queued_start_on_a_busy_vm_does_not_hold_the_service_lock() {
    let lifecycle = Arc::new(concurrent_lifecycle());
    let held_vm = lifecycle.vms.of("a").read_owned().await;
    let waiter = tokio::spawn({
        let lifecycle = Arc::clone(&lifecycle);
        async move {
            let _guard = lifecycle.start("a").await;
        }
    });
    wait_for_waiter(&lifecycle, "a", &waiter).await;
    assert!(
        lifecycle.vz.try_write().is_ok(),
        "start() must acquire the VM lock before vz so a queued start does not hold vz"
    );
    drop(held_vm);
    tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("queued start() did not finish")
        .unwrap();
}

#[tokio::test]
async fn sequential_churn_stays_bounded_by_initial_threshold() {
    let lifecycle = concurrent_lifecycle();
    for i in 0..200 {
        let _guard = lifecycle.start(&format!("vm-{i}")).await;
    }
    assert!(
        lifecycle.vms.len() <= INITIAL_PRUNE_THRESHOLD,
        "dead entries should stay bounded: {}",
        lifecycle.vms.len()
    );
}

#[tokio::test]
async fn steady_state_traffic_reclaims_dead_entries_after_a_burst() {
    let lifecycle = concurrent_lifecycle();
    let burst: Vec<_> = (0..500)
        .map(|i| lifecycle.try_idle(&format!("burst-{i}")).unwrap())
        .collect();
    assert_eq!(lifecycle.vms.len(), 500);
    let peak_threshold = lifecycle.vms.prune_threshold();
    assert!(
        peak_threshold >= 500,
        "threshold did not grow amortized: {peak_threshold}"
    );
    let peak_capacity = lifecycle.vms.capacity();
    drop(burst);

    // Drive reclamation purely through production `of()` calls reusing a small
    // working set of IDs (no new IDs and no test-only prune helper).
    let ops = peak_threshold.saturating_add(16);
    for i in 0..ops {
        let _guard = lifecycle.try_idle(&format!("hot-{}", i % 4)).unwrap();
    }
    assert!(
        lifecycle.vms.len() <= 4,
        "dead burst entries were not reclaimed by production traffic: len={}",
        lifecycle.vms.len()
    );
    assert_eq!(lifecycle.vms.prune_threshold(), INITIAL_PRUNE_THRESHOLD);
    assert!(
        lifecycle.vms.capacity() < peak_capacity,
        "capacity did not shrink after burst: {} vs {peak_capacity}",
        lifecycle.vms.capacity()
    );
}

#[tokio::test]
async fn cancelled_waiter_leaves_no_stuck_lock_and_reuses_live_entry() {
    let lifecycle = Arc::new(concurrent_lifecycle());
    let held = lifecycle.start("cancel-me").await;
    let waiter = tokio::spawn({
        let lifecycle = Arc::clone(&lifecycle);
        async move {
            let _guard = lifecycle.share(&["cancel-me"]).await;
        }
    });
    wait_for_waiter(&lifecycle, "cancel-me", &waiter).await;
    waiter.abort();
    let _ = waiter.await;
    assert_eq!(lifecycle.vms.strong_count("cancel-me"), 1);
    drop(held);
    assert_eq!(lifecycle.vms.strong_count("cancel-me"), 0);
    let _reused = tokio::time::timeout(Duration::from_secs(2), lifecycle.start("cancel-me"))
        .await
        .expect("cancelled waiter poisoned the VM lock");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_multi_vm_shares_never_deadlock_or_duplicate_live_locks() {
    let lifecycle = Arc::new(concurrent_lifecycle());
    let mut tasks = Vec::new();
    for round in 0..40 {
        let lifecycle = Arc::clone(&lifecycle);
        tasks.push(tokio::spawn(async move {
            if round % 3 == 0 {
                let _s = lifecycle.start("b").await;
            } else {
                let _g = lifecycle.share(&["c", "a", "b", "a"]).await;
            }
        }));
    }
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("concurrent shares/starts deadlocked")
            .unwrap();
    }
    assert!(lifecycle.vz.try_write().is_ok());
}

#[tokio::test]
async fn exclusive_mode_queues_second_start_until_first_drops() {
    let lifecycle = Arc::new(VmLifecycle::with_exclusive_starts());
    let first = lifecycle.start("vm-a").await;
    let second = tokio::spawn({
        let lifecycle = Arc::clone(&lifecycle);
        async move {
            let _guard = lifecycle.start("vm-b").await;
        }
    });
    tokio::task::yield_now().await;
    assert!(!second.is_finished(), "exclusive mode let a sibling start proceed");
    assert_eq!(lifecycle.vms.len(), 0);
    drop(first);
    tokio::time::timeout(Duration::from_secs(2), second)
        .await
        .expect("second start did not proceed after exclusive start ended")
        .unwrap();
}
