use super::*;

#[tokio::test]
async fn a_stale_instance_sweep_leaves_a_starting_vm_to_its_owner() {
    let (state, _directory) = make_test_state_with_tempdir();
    let gone = 99_999_999;
    let sockets = ["starting", "stale"].map(|id| {
        let session = state.run_dir.join("persistent").join(id);
        std::fs::create_dir_all(&session).unwrap();
        crate::tests::insert_fake_instance_with_session_dir(&state, id, gone, session.clone());
        state.instances.lock().unwrap().get_mut(id).unwrap().persistent = true;
        let socket = session.join("process.sock");
        std::fs::write(&socket, "").unwrap();
        socket
    });
    let start = state.lifecycle.start("starting").await;
    state.cleanup_stale_instances();
    {
        let instances = state.instances.lock().unwrap();
        let (has_starting, has_stale) = (instances.contains_key("starting"), instances.contains_key("stale"));
        drop(instances);
        assert!(has_starting);
        assert!(!has_stale);
    }
    assert!(sockets[0].exists());
    assert!(!sockets[1].exists());
    state.cleanup_stale_instances_for_start("starting");
    assert!(!state.instances.lock().unwrap().contains_key("starting"));
    drop(start);
}

/// Discriminant proof for `try_idle()` in `cleanup_stale_instances`: an old
/// dead PID (`99_999_999`) sits in `instances` with a socket on disk while a
/// replacement start holds the per-VM lock. Removing `try_idle()` causes the
/// sweep to evict the entry and delete its socket.
#[tokio::test]
async fn cleanup_stale_instances_protects_replacement_socket_during_start() {
    let (state, _directory) = make_test_state_with_tempdir();
    let session = state.run_dir.join("persistent").join("replaced");
    std::fs::create_dir_all(&session).unwrap();
    let socket = session.join("process.sock");
    std::fs::write(&socket, "replacement-socket").unwrap();
    crate::tests::insert_fake_instance_with_session_dir(&state, "replaced", 99_999_999, session.clone());
    let start = state.lifecycle.start("replaced").await;
    state.cleanup_stale_instances();
    assert!(
        state.instances.lock().unwrap().contains_key("replaced"),
        "sweep evicted a VM whose start owns its per-VM lock"
    );
    assert!(socket.exists(), "sweep unlinked the socket owned by a concurrent start");
    drop(start);
    state.cleanup_stale_instances();
    assert!(!state.instances.lock().unwrap().contains_key("replaced"));
    assert!(!socket.exists());
}

#[tokio::test]
async fn reconcile_defunct_skips_starting_vm_and_marks_idle_vm() {
    let (state, _directory) = make_test_state_with_tempdir();
    for name in ["starting-vm", "idle-vm"] {
        let mut entry = test_persistent_entry(name, PathBuf::new());
        entry.session_dir = state.run_dir.join("persistent").join(&entry.id);
        std::fs::create_dir_all(&entry.session_dir).unwrap();
        std::fs::write(entry.session_dir.join("process.log"), "Kernel panic - test\n").unwrap();
        state.persistent_registry.lock().unwrap().register(entry).unwrap();
    }
    let starting_id = state
        .persistent_registry
        .lock()
        .unwrap()
        .get("starting-vm")
        .unwrap()
        .id
        .clone();
    let _start = state.lifecycle.start(&starting_id).await;
    state.reconcile_persistent_defunct_from_logs_at(10_000, None);
    let (starting_defunct, idle_defunct) = {
        let registry = state.persistent_registry.lock().unwrap();
        (
            registry.get("starting-vm").unwrap().defunct,
            registry.get("idle-vm").unwrap().defunct,
        )
    };
    assert!(!starting_defunct);
    assert!(idle_defunct);
}

/// Deterministic checks for per-start fatal-log reconciliation:
/// 1. When A just advanced `last_defunct_reconcile_ms`, B's own start still
///    examines B's fatal boot log without waiting for the 1-second throttle.
/// 2. When the global sweep IS allowed, `skip = Some(owned)` prevents B's boot
///    log from being examined a second time while still marking an idle peer.
#[tokio::test]
async fn concurrent_start_still_reconciles_its_own_fatal_log_within_throttle_window() {
    let (state, _directory) = make_test_state_with_tempdir();
    for name in ["vm-a", "vm-b", "vm-c"] {
        let mut entry = test_persistent_entry(name, PathBuf::new());
        entry.session_dir = state.run_dir.join("persistent").join(&entry.id);
        std::fs::create_dir_all(&entry.session_dir).unwrap();
        if name != "vm-a" {
            std::fs::write(entry.session_dir.join("process.log"), "Kernel panic - test\n").unwrap();
        }
        state.persistent_registry.lock().unwrap().register(entry).unwrap();
    }
    let id_a = state
        .persistent_registry
        .lock()
        .unwrap()
        .get("vm-a")
        .unwrap()
        .id
        .clone();
    let id_b = state
        .persistent_registry
        .lock()
        .unwrap()
        .get("vm-b")
        .unwrap()
        .id
        .clone();

    let start_a = state.lifecycle.start(&id_a).await;
    let start_b = state.lifecycle.start(&id_b).await;
    // A runs at t = 10_000 ms; B is skipped because start_b holds B's lock.
    state.reconcile_persistent_defunct_for_start_at(&id_a, 10_000);
    assert!(!state.persistent_registry.lock().unwrap().get("vm-b").unwrap().defunct);
    assert!(state.persistent_registry.lock().unwrap().get("vm-c").unwrap().defunct);

    // B runs inside the 1-second throttle window (t = 10_500 ms).
    state.reconcile_persistent_defunct_for_start_at(&id_b, 10_500);
    assert!(
        state.persistent_registry.lock().unwrap().get("vm-b").unwrap().defunct,
        "VM B must still reconcile its own fatal boot log within the 1s global throttle window"
    );
    drop((start_a, start_b));
}

#[tokio::test]
async fn global_defunct_sweep_skips_the_vm_already_checked_by_start() {
    let (state, _directory) = make_test_state_with_tempdir();
    for name in ["owned-vm", "peer-vm"] {
        let mut entry = test_persistent_entry(name, PathBuf::new());
        entry.session_dir = state.run_dir.join("persistent").join(&entry.id);
        std::fs::create_dir_all(&entry.session_dir).unwrap();
        std::fs::write(entry.session_dir.join("process.log"), "Kernel panic - test\n").unwrap();
        state.persistent_registry.lock().unwrap().register(entry).unwrap();
    }
    let owned_id = state
        .persistent_registry
        .lock()
        .unwrap()
        .get("owned-vm")
        .unwrap()
        .id
        .clone();
    state.reconcile_persistent_defunct_from_logs_at(20_000, Some(&owned_id));
    let (owned_defunct, peer_defunct) = {
        let registry = state.persistent_registry.lock().unwrap();
        (
            registry.get("owned-vm").unwrap().defunct,
            registry.get("peer-vm").unwrap().defunct,
        )
    };
    assert!(
        !owned_defunct,
        "global sweep must not re-read the owned VM already checked by its start"
    );
    assert!(peer_defunct, "global sweep must still mark idle peer VMs defunct");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fatal_log_refuses_start_even_when_global_throttle_is_active() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let id = starts.stopped_vm("panicked");
    let session_dir = starts.state.run_dir.join("persistent").join(&id);
    std::fs::write(session_dir.join("process.log"), "Kernel panic - test\n").unwrap();
    // Deterministically place the global throttle far in the future.
    let future_ms = ServiceState::current_epoch_ms().saturating_add(60_000);
    starts
        .state
        .last_defunct_reconcile_ms
        .store(future_ms, Ordering::Release);

    let err = settled(starts.start(&id))
        .await
        .expect_err("start must refuse a VM whose boot log shows a fatal error");
    assert!(err.body.error.contains("is defunct"), "{err:?}");
    assert_eq!(starts.spawns(&id), 0, "defunct VM must not spawn a process");
}
