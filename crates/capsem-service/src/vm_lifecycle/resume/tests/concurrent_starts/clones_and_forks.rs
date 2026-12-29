use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_waits_for_the_start_of_its_source() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let id = starts.stopped_vm("fork-source");
    let mut start = starts.start(&id);
    starts.until_spawned(&id, &mut start).await;

    let (state, source_id) = (Arc::clone(&starts.state), id.clone());
    let fork_task = tokio::spawn(async move {
        crate::vm_files::handle_fork(
            crate::tests::operator_actor(),
            State(state),
            Path(source_id),
            Json(ForkRequest {
                expected: None,
                name: "forked-child".into(),
                description: None,
                labels: None,
            }),
        )
        .await
    });
    until_lock_contended(&starts.state, &id, &fork_task).await;
    assert!(!fork_task.is_finished(), "fork overlapped the start of its source");

    starts.tell(&id, "fail");
    let start_err = settled(start).await.expect_err("start must fail on fake process exit");
    assert!(
        start_err.body.error.contains("exited before signalling ready"),
        "unexpected start failure reason: {start_err:?}"
    );
    let forked = tokio::time::timeout(std::time::Duration::from_secs(10), fork_task)
        .await
        .expect("fork timed out after source start ended")
        .expect("fork task panicked")
        .expect("fork of stopped source must succeed after failed start");
    assert_eq!(forked.0.name, "forked-child");
    let (forked_from, child_dir) = starts
        .state
        .persistent_registry
        .lock()
        .unwrap()
        .get("forked-child")
        .map(|entry| (entry.forked_from.clone(), entry.session_dir.clone()))
        .expect("forked-child must be registered");
    assert_eq!(forked_from.as_deref(), Some(id.as_str()));
    assert_eq!(
        std::fs::read_to_string(child_dir.join("guest/workspace/notes.txt")).unwrap(),
        "from-fork-source"
    );
}

/// Fork of a stopped source succeeds cleanly and registers the cloned workspace.
/// (Actual exclusion while `handle_fork` is parked is verified by
/// `fork_of_running_source_blocks_source_start_until_gate_releases`.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_of_stopped_source_copies_workspace_and_registers_child() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let source = starts.stopped_vm("fork-stopped-src");
    let forked = crate::vm_files::handle_fork(
        crate::tests::operator_actor(),
        State(Arc::clone(&starts.state)),
        Path(source.clone()),
        Json(ForkRequest {
            expected: None,
            name: "fork-stopped-child".into(),
            description: None,
            labels: None,
        }),
    )
    .await
    .expect("fork of stopped source must succeed");
    assert_eq!(forked.0.name, "fork-stopped-child");
    let child_dir = starts
        .state
        .persistent_registry
        .lock()
        .unwrap()
        .get("fork-stopped-child")
        .expect("fork-stopped-child must be registered")
        .session_dir
        .clone();
    assert_eq!(
        std::fs::read_to_string(child_dir.join("guest/workspace/notes.txt")).unwrap(),
        "from-fork-stopped-src"
    );
    starts.finish(&[]).await;
}

/// Real `handle_fork` of a RUNNING source parked at `ForkGate`: at the
/// `VmLifecycle` layer an unrelated VM's lock is free while the source is frozen,
/// and a start of the source itself waits on the source's lock until the gate
/// releases. (End-to-end `handle_resume` of an unrelated VM still waits on the
/// pre-existing `policy_mutation` guard held by `fork_owned` across `CloneState`,
/// so `other` is spawned after the fork completes.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_of_running_source_blocks_source_start_until_gate_releases() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let other = starts.stopped_vm("independent-during-fork");
    let source_dir = starts.state.run_dir.join("sessions/running-fork-src");
    std::fs::create_dir_all(source_dir.join("system")).unwrap();
    std::fs::create_dir_all(source_dir.join("guest/workspace")).unwrap();
    std::fs::write(source_dir.join("system/rootfs.img"), b"data").unwrap();
    std::fs::write(source_dir.join("guest/workspace/notes.txt"), b"running-state").unwrap();
    let uds_path = starts.dir.path().join("running-fork-src.sock");
    starts.state.instances.lock().unwrap().insert(
        "running-fork-src".into(),
        InstanceInfo {
            environment: None,
            terminal: None,
            browser_request: None,
            browser_revision: 0,
            credential_login: None,
            pending_credentials: Vec::new(),
            id: "running-fork-src".into(),
            name: "running-fork-src".into(),
            uds_path: uds_path.clone(),
            session_dir: source_dir.clone(),
            labels: None,
            ..crate::tests::test_instance()
        },
    );
    let gate = Arc::new(crate::tests::ForkGate {
        frozen: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let owner = crate::tests::spawn_fake_fork_owner_gated(&uds_path, source_dir, None, Some(Arc::clone(&gate)));

    let fork_task = tokio::spawn({
        let state = Arc::clone(&starts.state);
        async move {
            crate::vm_files::handle_fork(
                crate::tests::operator_actor(),
                State(state),
                Path("running-fork-src".into()),
                Json(ForkRequest {
                    expected: None,
                    name: "running-fork-child".into(),
                    description: None,
                    labels: None,
                }),
            )
            .await
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), gate.frozen.notified())
        .await
        .expect("fake fork owner never reached the freeze gate");

    // At the VmLifecycle layer, an unrelated VM is not locked by fork_owned.
    // (End-to-end handle_resume still waits on pre-existing `policy_mutation`
    // held by fork_owned across CloneState.)
    let other_guard = tokio::time::timeout(std::time::Duration::from_secs(2), starts.state.lifecycle.start(&other))
        .await
        .expect("fork_owned must not lock unrelated VMs in VmLifecycle");
    drop(other_guard);

    let source_start = tokio::spawn({
        let state = Arc::clone(&starts.state);
        async move {
            let _guard = state.lifecycle.start("running-fork-src").await;
        }
    });
    until_lock_contended(&starts.state, "running-fork-src", &source_start).await;
    assert!(!source_start.is_finished(), "source start bypassed held fork lock");

    gate.release.notify_one();
    let forked = tokio::time::timeout(std::time::Duration::from_secs(10), fork_task)
        .await
        .expect("fork timed out after gate release")
        .expect("fork task panicked")
        .expect("gated fork must succeed");
    assert_eq!(forked.0.name, "running-fork-child");
    assert!(forked.0.size_bytes > 0);
    let commands = tokio::time::timeout(std::time::Duration::from_secs(5), owner)
        .await
        .expect("fake fork owner did not finish")
        .unwrap();
    assert!(
        commands
            .iter()
            .any(|cmd| matches!(cmd, ServiceToProcess::CloneState { .. })),
        "fake fork owner did not receive CloneState: {commands:?}"
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), source_start)
        .await
        .expect("source start did not proceed after fork released")
        .unwrap();
    let child_dir = starts
        .state
        .persistent_registry
        .lock()
        .unwrap()
        .get("running-fork-child")
        .expect("running-fork-child must be registered")
        .session_dir
        .clone();
    assert_eq!(
        std::fs::read_to_string(child_dir.join("guest/workspace/notes.txt")).unwrap(),
        "running-state"
    );
    let mut other_start = starts.start(&other);
    starts.until_spawned(&other, &mut other_start).await;
    starts.tell(&other, "release");
    settled(other_start).await.unwrap();
    starts.finish(&[&other]).await;
}

#[tokio::test]
async fn a_create_holds_the_source_it_clones_by_name_and_uuid() {
    for by_uuid in [false, true] {
        let (state, _dir) = make_test_state_with_tempdir();
        let entry = test_persistent_entry("clone-src", state.run_dir.join("persistent/clone-src"));
        let source_id = entry.id.clone();
        let source_ref = if by_uuid { source_id.clone() } else { entry.name.clone() };
        state.persistent_registry.lock().unwrap().register(entry).unwrap();

        let guard = vm_lifecycle::share_for_create(&state, "new-vm", Some(&source_ref)).await;
        assert!(
            guard.locked_ids().unwrap().contains(&source_id),
            "by_uuid={by_uuid} must lock canonical source id"
        );
        let start = tokio::spawn({
            let state = Arc::clone(&state);
            let source_id = source_id.clone();
            async move {
                let _g = state.lifecycle.start(&source_id).await;
            }
        });
        until_lock_contended(&state, &source_id, &start).await;
        assert!(!start.is_finished());
        drop(guard);
        tokio::time::timeout(std::time::Duration::from_secs(2), start)
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn a_create_locks_both_candidates_when_name_matches_another_vms_id() {
    let (state, _dir) = make_test_state_with_tempdir();
    let mut by_id = test_persistent_entry("alpha", state.run_dir.join("persistent/alpha"));
    let shared_ref = by_id.id.clone();
    by_id.name = "alpha".into();
    let mut by_name = test_persistent_entry(&shared_ref, state.run_dir.join("persistent/beta"));
    let name_vm_id = by_name.id.clone();
    by_name.name = shared_ref.clone();
    state.persistent_registry.lock().unwrap().register(by_id).unwrap();
    state.persistent_registry.lock().unwrap().register(by_name).unwrap();
    let locked = vm_lifecycle::share_for_create(&state, "new-vm", Some(&shared_ref))
        .await
        .locked_ids()
        .unwrap()
        .to_vec();
    assert!(locked.contains(&shared_ref));
    assert!(locked.contains(&name_vm_id));
}

#[tokio::test]
async fn share_for_create_retries_when_source_changes_while_waiting() {
    let (state, _dir) = make_test_state_with_tempdir();
    let old_entry = test_persistent_entry("moving-name", state.run_dir.join("persistent/old"));
    let old_id = old_entry.id.clone();
    state.persistent_registry.lock().unwrap().register(old_entry).unwrap();

    let held_old = state.lifecycle.start(&old_id).await;
    let create_task = tokio::spawn({
        let state = Arc::clone(&state);
        async move {
            let guard = vm_lifecycle::share_for_create(&state, "target", Some("moving-name")).await;
            guard.locked_ids().unwrap().to_vec()
        }
    });
    until_lock_contended(&state, &old_id, &create_task).await;

    let mut new_entry = test_persistent_entry("moving-name", state.run_dir.join("persistent/new"));
    let new_id = new_entry.id.clone();
    new_entry.name = "moving-name".into();
    state
        .persistent_registry
        .lock()
        .unwrap()
        .unregister("moving-name")
        .unwrap();
    state.persistent_registry.lock().unwrap().register(new_entry).unwrap();
    drop(held_old);
    let locked = tokio::time::timeout(std::time::Duration::from_secs(5), create_task)
        .await
        .expect("share_for_create did not retry and finish")
        .unwrap();
    assert!(locked.contains(&new_id), "must lock reassigned source: {locked:?}");
    assert!(!locked.contains(&old_id), "must release stale source: {locked:?}");
}

#[test]
fn provision_refuses_clone_when_source_was_not_locked() {
    let (state, _dir) = make_test_state_with_tempdir();
    crate::tests::install_test_runtime_assets(&state);
    let mut entry = test_persistent_entry("unlocked-src", PathBuf::new());
    entry.session_dir = state.run_dir.join("persistent").join(&entry.id);
    entry.asset_pins = state.runtime_asset_set().unwrap().pins;
    std::fs::create_dir_all(entry.session_dir.join("guest/workspace")).unwrap();
    std::fs::create_dir_all(entry.session_dir.join("system")).unwrap();
    std::fs::write(entry.session_dir.join("system/rootfs.img"), b"data").unwrap();
    state.persistent_registry.lock().unwrap().register(entry).unwrap();

    let err = state
        .provision_sandbox(ProvisionOptions {
            id: "clone-target",
            name: "clone-target",
            ram_mb: 512,
            cpus: 1,
            scratch_disk_size_gb: 0,
            version_override: None,
            persistent: false,
            env: None,
            labels: None,
            environment: None,
            description: None,
            from: Some(crate::CloneFrom {
                source: "unlocked-src".into(),
                expected: None,
                cancel: None,
                replace_image: false,
                locked_source_ids: Some(vec![]),
            }),
        })
        .expect_err("provision must refuse unlocked clone source");
    assert!(err.to_string().contains("lifecycle locks"), "{err:#}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_clones_and_starts_do_not_overlap_or_deadlock() {
    let (state, _dir) = make_test_state_with_tempdir();
    let entry = test_persistent_entry("stress-src", state.run_dir.join("persistent/stress-src"));
    let src_id = entry.id.clone();
    state.persistent_registry.lock().unwrap().register(entry).unwrap();
    let active_starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let active_clones = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut tasks = Vec::new();
    for i in 0..24 {
        let state = Arc::clone(&state);
        let src_id = src_id.clone();
        let active_starts = Arc::clone(&active_starts);
        let active_clones = Arc::clone(&active_clones);
        tasks.push(tokio::spawn(async move {
            if i % 2 == 0 {
                let _g = state.lifecycle.start(&src_id).await;
                let prev = active_starts.fetch_add(1, Ordering::SeqCst);
                assert_eq!(prev, 0, "two starts of the same VM overlapped");
                assert_eq!(active_clones.load(Ordering::SeqCst), 0, "start overlapped clone");
                tokio::task::yield_now().await;
                active_starts.fetch_sub(1, Ordering::SeqCst);
            } else {
                let _g = vm_lifecycle::share_for_create(&state, &format!("c-{i}"), Some(&src_id)).await;
                active_clones.fetch_add(1, Ordering::SeqCst);
                assert_eq!(active_starts.load(Ordering::SeqCst), 0, "clone overlapped start");
                tokio::task::yield_now().await;
                active_clones.fetch_sub(1, Ordering::SeqCst);
            }
        }));
    }
    for task in tasks {
        tokio::time::timeout(std::time::Duration::from_secs(10), task)
            .await
            .expect("concurrent clone/start stress deadlocked")
            .unwrap();
    }
}
