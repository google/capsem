use super::*;

/// Fill `10 - remaining` of the default 10 `max_concurrent_vms` places through
/// the real reservation path (upstream `ui-metadata.generated.json` does not
/// yet expose `vm.resources.max_concurrent_vms` to `settings.toml` overrides).
fn occupy_launch_slots(state: &ServiceState, remaining: usize) -> Vec<capsem_service::lifecycle::LaunchSlot<'_>> {
    let default_limit = capsem_core::net::policy_config::load_merged_vm_settings()
        .max_concurrent_vms
        .unwrap_or(10) as usize;
    assert_eq!(default_limit, 10);
    (0..(default_limit - remaining))
        .map(|index| state.reserve_launch_slot(&format!("occupied-{index}"), None).unwrap())
        .collect()
}

async fn wait_for_eviction(state: &ServiceState, id: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.instances.lock().unwrap().contains_key(id) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("VM was never evicted from instances");
}

async fn wait_for_spawn_or_finish(starts: &Starts, id: &str, handle: &tokio::task::JoinHandle<Result<(), AppError>>) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while starts.spawns(id) == 0 && !handle.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("operation neither spawned nor finished");
}

/// Ten child processes running the test fixture saturate the default limit of
/// 10. While VM A is evicted and parked inside `handle_stop`'s
/// `cancel_and_wait`, all ten children remain alive and starting an 11th VM
/// must be refused with `409 Conflict` and zero spawns.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_keeps_all_ten_live_slots_until_native_exit() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let limit = capsem_core::net::policy_config::load_merged_vm_settings()
        .max_concurrent_vms
        .unwrap_or(10) as usize;
    assert_eq!(limit, 10);

    let mut ids = Vec::with_capacity(limit);
    let mut gens = Vec::with_capacity(limit);
    for i in 0..limit {
        let id = starts.stopped_vm(&format!("ten-vm-{i}"));
        let mut h = starts.start(&id);
        starts.until_spawned(&id, &mut h).await;
        starts.tell(&id, "release");
        settled(h).await.unwrap();
        let gen = starts.state.instances.lock().unwrap().get(&id).unwrap().generation;
        ids.push(id);
        gens.push(gen);
    }

    let vm_a = ids[0].clone();
    let barrier = starts.state.containers.hold_activity_for_tests(&vm_a);
    let stop_task = tokio::spawn({
        let state = Arc::clone(&starts.state);
        let vm_a = vm_a.clone();
        async move { handle_stop(crate::tests::operator_actor(), State(state), Path(vm_a)).await }
    });
    wait_for_eviction(&starts.state, &vm_a).await;
    assert!(!stop_task.is_finished());
    for (id, gen) in ids.iter().zip(gens.iter()) {
        assert!(starts.state.retirements.is_live(id, *gen).unwrap());
    }

    let vm_b = starts.stopped_vm("ten-extra-11");
    // Pre-release vm_b so if a regression spawns it anyway, it settles cleanly
    // instead of blocking Tokio shutdown before the assertion failure is reported.
    starts.tell(&vm_b, "release");
    let extra_res = settled(starts.start(&vm_b)).await;
    let extra_spawns = starts.spawns(&vm_b);
    let extra_registered = starts.state.instances.lock().unwrap().contains_key(&vm_b);

    drop(barrier);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), stop_task)
        .await
        .expect("stop_task did not finish after barrier release")
        .unwrap()
        .unwrap();

    // If the 11th VM was refused as expected, verify the freed slot now allows it.
    let post_stop_ok = if extra_res.is_err() && extra_spawns == 0 {
        let res = settled(starts.start(&vm_b)).await;
        res.is_ok() && starts.spawns(&vm_b) == 1
    } else {
        false
    };

    let mut active: Vec<&str> = ids.iter().skip(1).map(String::as_str).collect();
    if extra_registered || post_stop_ok {
        active.push(vm_b.as_str());
    }
    let retire_state = Arc::clone(&starts.state);
    starts.finish(&active).await;
    for (id, gen) in ids.iter().zip(gens.iter()) {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            retire_state.retirements.wait_exit(id, *gen),
        )
        .await;
    }
    assert_eq!(
        extra_spawns, 0,
        "11th VM spawned while all ten children were live (extra_res={extra_res:?})"
    );
    assert!(!extra_registered, "11th VM registered while all ten children were live");
    let extra_err = extra_res.expect_err("11th VM must be refused while all ten children are live");
    assert_eq!(extra_err.status, StatusCode::CONFLICT, "{extra_err:?}");
    assert!(
        extra_err.body.error.contains("concurrent VMs reached (10)"),
        "{extra_err:?}"
    );
    assert!(post_stop_ok, "slot freed after stop did not allow the 11th VM to start");
    assert!(!retire_state.retirements.has_live());
}

/// With 9 of 10 launch slots occupied (1 slot remaining): while A is stopping
/// (evicted, still live), starting B is refused immediately. When a start fails
/// with the fixture exit error, both its slot and per-VM lock are released.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_starts_share_capacity_limit_and_release_slot_on_failure() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let occupied = occupy_launch_slots(&starts.state, 1);
    let (a, b) = (starts.stopped_vm("cap1-a"), starts.stopped_vm("cap1-b"));

    let mut sa = starts.start(&a);
    starts.until_spawned(&a, &mut sa).await;
    let refused = settled(starts.start(&b))
        .await
        .expect_err("start(b) must be refused at effective capacity 1");
    assert_eq!(refused.status, StatusCode::CONFLICT, "{refused:?}");
    assert!(
        refused.body.error.contains("concurrent VMs reached (10)"),
        "{refused:?}"
    );
    assert_eq!(starts.spawns(&b), 0);

    starts.tell(&a, "fail");
    let fail_err = settled(sa).await.expect_err("fake process failure must fail start(a)");
    assert!(
        fail_err.body.error.contains("exited before signalling ready"),
        "unexpected failure error: {fail_err:?}"
    );

    let mut sb = starts.start(&b);
    starts.until_spawned(&b, &mut sb).await;
    starts.tell(&b, "release");
    settled(sb).await.unwrap();

    // Now stop B with a container barrier: C must stay refused until B exits.
    let gen_b = starts.state.instances.lock().unwrap().get(&b).unwrap().generation;
    let barrier = starts.state.containers.hold_activity_for_tests(&b);
    let stop_b = tokio::spawn({
        let state = Arc::clone(&starts.state);
        let b = b.clone();
        async move { handle_stop(crate::tests::operator_actor(), State(state), Path(b)).await }
    });
    wait_for_eviction(&starts.state, &b).await;
    assert!(starts.state.retirements.is_live(&b, gen_b).unwrap());
    let c = starts.stopped_vm("cap1-c");
    let refused_during_stop = settled(starts.start(&c))
        .await
        .expect_err("start(c) must stay refused while evicted B is still live");
    assert_eq!(refused_during_stop.status, StatusCode::CONFLICT);
    assert_eq!(starts.spawns(&c), 0);

    drop(barrier);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), stop_b)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    let mut sc = starts.start(&c);
    starts.until_spawned(&c, &mut sc).await;
    starts.tell(&c, "release");
    settled(sc).await.unwrap();
    drop(occupied);
    starts.finish(&[&c]).await;
}

/// With 8 of 10 launch slots occupied (2 slots remaining): two starts overlap,
/// duplicate persistent create names are refused while another VM is starting,
/// and stopping one VM still leaves one free slot for a sibling start.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_starts_within_capacity_overlap_and_duplicate_name_is_refused() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let occupied = occupy_launch_slots(&starts.state, 2);
    let (a, b) = (starts.stopped_vm("cap2-a"), starts.stopped_vm("cap2-b"));

    let mut sa = starts.start(&a);
    let mut sb = starts.start(&b);
    starts.until_spawned(&a, &mut sa).await;
    starts.until_spawned(&b, &mut sb).await;
    starts.tell(&b, "release");
    settled(sb).await.unwrap();
    assert!(!sa.is_finished(), "releasing b must not finish a");

    // Genuine concurrent duplicate-name reservation while A is actively starting
    // (drop the 8 filler slots so A + B + create-1 fit cleanly within limit 10).
    drop(occupied);
    let first_slot = starts
        .state
        .reserve_launch_slot_for_generation("create-1", Some("shared-name"), Some(capsem_crypto::uuid_v4()))
        .unwrap();
    let dup_err = starts
        .state
        .off_worker(|state| {
            state.provision_sandbox(ProvisionOptions {
                persistent: true,
                ..crate::tests::test_provision_options("create-2", "shared-name")
            })
        })
        .await
        .unwrap()
        .expect_err("duplicate persistent create must be refused while another VM starts");
    let dup_refusal = crate::vm_files::provision_failure(&dup_err);
    assert_eq!(dup_refusal.status, StatusCode::CONFLICT, "{dup_refusal:?}");
    assert!(
        dup_refusal.body.error.contains("already exists"),
        "unexpected duplicate error: {dup_refusal:?}"
    );
    drop(first_slot);

    starts.tell(&a, "release");
    settled(sa).await.unwrap();

    // Stop B, re-occupy 8 of 10 places (effective capacity 2), then stop A and
    // park A inside cancel_and_wait: 1 of 2 places remains free so B can start
    // immediately while A is still retiring.
    let stop_b = shutdown_vm_process(&starts.state, &b, ShutdownMode::Retain, None).await;
    assert!(stop_b.is_ok());
    let occupied_name = occupy_launch_slots(&starts.state, 2);
    let barrier = starts.state.containers.hold_activity_for_tests(&a);
    let stop_a = tokio::spawn({
        let state = Arc::clone(&starts.state);
        let a = a.clone();
        async move { handle_stop(crate::tests::operator_actor(), State(state), Path(a)).await }
    });
    wait_for_eviction(&starts.state, &a).await;
    let mut sb2 = starts.start(&b);
    starts.until_spawned(&b, &mut sb2).await;
    starts.tell(&b, "release");
    settled(sb2).await.unwrap();
    drop(barrier);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), stop_a)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(occupied_name);
    starts.finish(&[&b]).await;
}

/// With 9 of 10 launch slots occupied (1 slot remaining): verifies that a
/// cancelled `shutdown_vm_process` future keeps the live slot and refuses
/// service restart until that generation exits, and that failures before or
/// after reservation leak no slot. Note: automatic HTTP stop retry after
/// cancelling an evicted request is a separate pre-existing limitation.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_stop_and_delete_keep_slot_until_exit_and_failures_release_it() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let occupied = occupy_launch_slots(&starts.state, 1);
    let (a, b) = (starts.stopped_vm("del-a"), starts.stopped_vm("del-b"));

    // Failure before reservation: invalid persistent name consumes no slot.
    let bad = starts
        .state
        .off_worker(|state| {
            state.provision_sandbox(ProvisionOptions {
                persistent: true,
                ..crate::tests::test_provision_options("bad-id", "BAD NAME")
            })
        })
        .await
        .unwrap()
        .expect_err("invalid name must fail before reservation");
    assert!(bad.to_string().contains("must start with") || bad.to_string().contains("must contain only"));

    // Failure after reservation, before registration: duplicate existing persistent name.
    let dup_existing = starts
        .state
        .off_worker(|state| {
            state.provision_sandbox(ProvisionOptions {
                persistent: true,
                ..crate::tests::test_provision_options("dup-id", "del-a")
            })
        })
        .await
        .unwrap()
        .expect_err("existing persistent name must fail after reservation");
    assert!(dup_existing.to_string().contains("already exists"));

    // Start A successfully (slot is available because neither failure leaked).
    let mut sa = starts.start(&a);
    starts.until_spawned(&a, &mut sa).await;
    starts.tell(&a, "release");
    settled(sa).await.unwrap();
    let gen_a = starts.state.instances.lock().unwrap().get(&a).unwrap().generation;

    // Cancel a `stop_vm_process` future while parked on `cancel_and_wait`.
    let barrier = starts.state.containers.hold_activity_for_tests(&a);
    let stop_task = tokio::spawn({
        let state = Arc::clone(&starts.state);
        let a = a.clone();
        async move { shutdown_vm_process(&state, &a, ShutdownMode::Discard, Some(gen_a)).await }
    });
    wait_for_eviction(&starts.state, &a).await;
    stop_task.abort();
    assert!(stop_task.await.unwrap_err().is_cancelled());
    assert!(starts.state.retirements.is_live(&a, gen_a).unwrap());

    // Even after cancellation, A's live native child still blocks B and service restart.
    let blocked = settled(starts.start(&b))
        .await
        .expect_err("B must stay blocked after cancelled stop while A is still live");
    assert_eq!(blocked.status, StatusCode::CONFLICT);
    assert_eq!(starts.spawns(&b), 0);
    assert_eq!(
        crate::router_runtime::restart::accept_restart(&starts.state, Some(api::ServiceManager::Systemd))
            .await
            .unwrap_err()
            .status,
        StatusCode::CONFLICT
    );

    // Finish retiring the evicted child via its generation owner, then delete A.
    drop(barrier);
    starts
        .state
        .retirements
        .signal(&a, gen_a, process_control::Signal::Kill)
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        starts.state.retirements.wait_exit(&a, gen_a),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!starts.state.retirements.has_live());
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        starts.state.retirements.wait(&a, gen_a),
    )
    .await
    .unwrap()
    .unwrap();
    let _ = handle_delete(
        crate::tests::operator_actor(),
        State(Arc::clone(&starts.state)),
        Path(a.clone()),
    )
    .await
    .unwrap();

    // Slot is now free for B.
    let mut sb = starts.start(&b);
    starts.until_spawned(&b, &mut sb).await;
    starts.tell(&b, "release");
    settled(sb).await.unwrap();
    drop(occupied);
    starts.finish(&[&b]).await;
}

/// Runs under both concurrent (Linux) and exclusive (macOS / simulated) policies
/// to verify capacity, duplicate-name refusal, and failure release without
/// assuming parallel starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn capacity_and_duplicate_names_hold_without_assuming_parallel_starts() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let occupied = occupy_launch_slots(&starts.state, 1);
    let (a, b) = (starts.stopped_vm("pol-a"), starts.stopped_vm("pol-b"));

    let first_slot = starts
        .state
        .reserve_launch_slot_for_generation("slot-1", Some("only-name"), Some(capsem_crypto::uuid_v4()))
        .unwrap();
    let dup = starts
        .state
        .reserve_launch_slot_for_generation("slot-2", Some("only-name"), Some(capsem_crypto::uuid_v4()))
        .unwrap_err();
    assert!(dup.to_string().contains("already exists"), "{dup}");
    let full = starts
        .state
        .reserve_launch_slot_for_generation("slot-3", Some("other-name"), Some(capsem_crypto::uuid_v4()))
        .unwrap_err();
    assert!(full.to_string().contains("concurrent VMs reached (10)"), "{full}");
    drop(first_slot);

    let mut sa = starts.start(&a);
    starts.until_spawned(&a, &mut sa).await;
    starts.tell(&a, "fail");
    let err = settled(sa).await.expect_err("failed start must report error");
    assert!(err.body.error.contains("exited before signalling ready"), "{err:?}");

    let sb = starts.start(&b);
    wait_for_spawn_or_finish(&starts, &b, &sb).await;
    starts.tell(&b, "release");
    settled(sb).await.unwrap();
    drop(occupied);
    starts.finish(&[&b]).await;
}

#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dead_idle_instance_is_reclaimed_to_free_a_launch_slot() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let occupied = occupy_launch_slots(&starts.state, 1);
    let dead_dir = starts.state.run_dir.join("sessions/dead-idle");
    std::fs::create_dir_all(&dead_dir).unwrap();
    crate::tests::insert_fake_instance_with_session_dir(&starts.state, "dead-idle", 99_999_999, dead_dir);
    let live_vm = starts.stopped_vm("replaces-slot");
    let mut start = starts.start(&live_vm);
    starts.until_spawned(&live_vm, &mut start).await;
    starts.tell(&live_vm, "release");
    settled(start).await.unwrap();
    assert!(!starts.state.instances.lock().unwrap().contains_key("dead-idle"));
    assert!(starts.state.instances.lock().unwrap().contains_key(&live_vm));
    drop(occupied);
    starts.finish(&[&live_vm]).await;
}

/// Cross-platform check that an evicted VM still occupies its launch slot and
/// blocks service restart until its child confirms exit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn evicted_live_process_still_occupies_its_slot_during_stop() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let occupied = occupy_launch_slots(&starts.state, 1);
    let vm_a = starts.stopped_vm("cap-evicted-a");
    let mut start_a = starts.start(&vm_a);
    starts.until_spawned(&vm_a, &mut start_a).await;
    starts.tell(&vm_a, "release");
    settled(start_a).await.unwrap();
    let gen_a = starts.state.instances.lock().unwrap().get(&vm_a).unwrap().generation;

    let barrier = starts.state.containers.hold_activity_for_tests(&vm_a);
    let stop_task = tokio::spawn({
        let state = Arc::clone(&starts.state);
        let vm_a = vm_a.clone();
        async move { handle_stop(crate::tests::operator_actor(), State(state), Path(vm_a)).await }
    });
    wait_for_eviction(&starts.state, &vm_a).await;
    assert!(!stop_task.is_finished());
    assert!(starts.state.retirements.is_live(&vm_a, gen_a).unwrap());

    let err = starts
        .state
        .off_worker(|state| {
            state.provision_sandbox(crate::tests::test_provision_options("cap-evicted-b", "cap-evicted-b"))
        })
        .await
        .unwrap()
        .expect_err("create must be refused while evicted VM A is still alive");
    let refusal = crate::vm_files::provision_failure(&err);
    assert_eq!(refusal.status, StatusCode::CONFLICT);
    assert!(
        refusal.body.error.contains("concurrent VMs reached (10)"),
        "{refusal:?}"
    );
    assert_eq!(
        crate::router_runtime::restart::accept_restart(&starts.state, Some(api::ServiceManager::Systemd))
            .await
            .unwrap_err()
            .status,
        StatusCode::CONFLICT
    );

    drop(barrier);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), stop_task)
        .await
        .expect("stop_task did not finish after barrier release")
        .unwrap()
        .unwrap();
    assert!(!starts.state.retirements.has_live());

    let vm_b = starts.stopped_vm("cap-evicted-b-resume");
    let mut start_b = starts.start(&vm_b);
    starts.until_spawned(&vm_b, &mut start_b).await;
    starts.tell(&vm_b, "release");
    settled(start_b).await.unwrap();
    drop(occupied);
    starts.finish(&[&vm_b]).await;
}

#[test]
fn interrupted_reaper_child_fixture() {
    let Ok(dir) = std::env::var("CAPSEM_TEST_INTERRUPTED_CHILD_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let binding: capsem_core::managed_sessions::VmBinding =
        serde_json::from_str(&std::env::var("CAPSEM_TEST_INTERRUPTED_CHILD_BINDING").unwrap()).unwrap();
    let parent = capsem_foundation::unix::process::parent_process_id().unwrap().get();
    let _owner = capsem_core::session::spawn_owner::enter(&dir, &binding, parent).unwrap();
    std::fs::write(dir.join("ready"), "").unwrap();
    while !dir.join("release").exists() {
        if dir.join("ping").exists() {
            std::fs::write(dir.join("pong"), "").unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::fs::write(dir.join("done"), "").unwrap();
}

/// Fault-injection test: interrupting the exit reaper after eviction must not
/// release the capacity slot or allow service restart while the tenth child
/// still responds. Once that child exits and a durable receipt is persisted,
/// the freed slot lets an eleventh VM start.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupted_reaper_keeps_capacity_and_blocks_restart_at_limit() {
    let _env = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let mut ids = Vec::new();
    let mut generations = Vec::new();
    for i in 0..9 {
        let id = starts.stopped_vm(&format!("lost-peer-{i}"));
        starts.tell(&id, "release");
        settled(starts.start(&id)).await.unwrap();
        generations.push(starts.state.instances.lock().unwrap()[&id].generation);
        ids.push(id);
    }

    let state = &starts.state;
    let id = "reaper-interrupted";
    let dir = starts.dir.path().join("reaper-probe");
    std::fs::create_dir_all(&dir).unwrap();
    crate::tests::insert_fake_instance_with_session_dir(state, id, 99_999_999, dir.clone());
    let gen = state.instances.lock().unwrap()[id].generation;
    let binding = capsem_core::managed_sessions::VmBinding::new(id.into(), gen).unwrap();
    capsem_core::session::spawn_owner::prepare(&dir, &binding, std::process::id()).unwrap();
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "vm_lifecycle::resume::tests::concurrent_starts::capacity::interrupted_reaper_child_fixture",
        "--nocapture",
    ])
    .env("CAPSEM_TEST_INTERRUPTED_CHILD_DIR", &dir)
    .env(
        "CAPSEM_TEST_INTERRUPTED_CHILD_BINDING",
        serde_json::to_string(&binding).unwrap(),
    )
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    let (child, reg) = state.retirements.spawn(id, gen, &mut cmd).unwrap();
    let pid = child.id().unwrap();
    state.instances.lock().unwrap().get_mut(id).unwrap().pid = pid;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !dir.join("ready").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("tenth child never acquired SpawnOwner");
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        Arc::clone(state),
        dir.join("vm.sock"),
        dir.clone(),
        reg,
    );
    assert!(state.evict_instance(id, gen).is_some());
    assert!(state.reserve_launch_slot("after-interruption", None).is_err());

    reaper.abort();
    assert!(reaper.await.unwrap_err().is_cancelled());
    assert!(state.retirements.wait_exit(id, gen).await.is_err());
    // While the tenth child is still alive, persisting an exit receipt must fail.
    assert!(state.persist_native_exit(&dir, &binding, false).is_err());

    let peer = starts.stopped_vm("after-interruption");
    starts.tell(&peer, "release");
    let refused = settled(starts.start(&peer)).await;
    let extra_spawns = starts.spawns(&peer);
    let restart_err = crate::router_runtime::restart::accept_restart(state, Some(api::ServiceManager::Systemd)).await;

    // Confirm the tenth child is still alive and responsive after the refusal.
    std::fs::write(dir.join("ping"), "").unwrap();
    let responded = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !dir.join("pong").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok();

    // Release the tenth child, confirm its exit durably, and verify recovery.
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !dir.join("done").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // Wait until the OS finishes reaping the exited child before fencing.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if state.persist_native_exit(&dir, &binding, false).is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("durable exit receipt did not succeed after child exited");

    let mut recovery_ok = false;
    if refused.is_err() && extra_spawns == 0 {
        recovery_ok = settled(starts.start(&peer)).await.is_ok();
    }
    if refused.is_ok() || recovery_ok {
        ids.push(peer);
    }
    let active: Vec<&str> = ids.iter().map(String::as_str).collect();
    starts.finish(&active).await;

    assert!(responded, "tenth child stopped responding before release");
    assert_eq!(extra_spawns, 0, "an eleventh VM spawned after reaper interruption");
    let err = refused.expect_err("eleventh VM must be refused while exit is unconfirmed");
    assert_eq!(err.status, StatusCode::CONFLICT, "{err:?}");
    assert_eq!(restart_err.unwrap_err().status, StatusCode::CONFLICT);
    assert!(recovery_ok, "durable exit receipt did not free the interrupted slot");
}

async fn spawn_owned_aborted_reaper(
    state: &Arc<ServiceState>,
    id: &str,
    label: &str,
    session_dir: &StdPath,
) -> (
    uuid::Uuid,
    capsem_core::managed_sessions::VmBinding,
    tokio::process::ChildStdin,
    u32,
) {
    use std::process::Stdio;
    crate::tests::insert_fake_instance_with_session_dir(state, id, 99_999_999, session_dir.to_path_buf());
    let generation = state.instances.lock().unwrap()[id].generation;
    let binding = capsem_core::managed_sessions::VmBinding::new(id.to_owned(), generation).unwrap();
    capsem_core::session::spawn_owner::prepare(session_dir, &binding, std::process::id()).unwrap();
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "managed_sessions::tests::recovery_native_child_fixture",
        "--nocapture",
    ])
    .env("CAPSEM_TEST_RECOVERY_ROOT", session_dir)
    .env("CAPSEM_TEST_RECOVERY_BINDING", serde_json::to_string(&binding).unwrap())
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    let (mut child, reg) = state.retirements.spawn(id, generation, &mut cmd).unwrap();
    let stdin = child.stdin.take().unwrap();
    let pid = child.id().unwrap();
    state.instances.lock().unwrap().get_mut(id).unwrap().pid = pid;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(session_dir.join("spawn-owner.json")).unwrap()).unwrap();
            if record["pid"].as_u64() == Some(u64::from(pid)) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fixture child never acquired SpawnOwner");
    let task = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.to_owned(),
        label.to_owned(),
        Arc::clone(state),
        session_dir.join("vm.sock"),
        session_dir.to_path_buf(),
        reg,
    );
    assert!(state.evict_instance(id, generation).is_some());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    (generation, binding, stdin, pid)
}

async fn wait_for_pid_exit(pid: u32) {
    use capsem_foundation::unix::process::{probe, ProcessId, ProcessState};
    let pid = ProcessId::try_from(pid).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while probe(pid).unwrap() != ProcessState::Gone {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fixture child never exited");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupted_generation_replacement_reconciles_old_slot_and_allows_restart() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let state = Arc::clone(&starts.state);
    let id = starts.stopped_vm("replace-interrupted");
    let session_dir = state.run_dir.join("persistent").join(&id);
    let (old_gen, old_binding, stdin, pid) =
        spawn_owned_aborted_reaper(&state, &id, "replace-interrupted", &session_dir).await;
    assert!(state.retirements.wait_exit(&id, old_gen).await.is_err());
    assert!(state.persist_native_exit(&session_dir, &old_binding, false).is_err());
    drop(stdin);
    wait_for_pid_exit(pid).await;

    // Resuming without calling persist_native_exit() first must fence, retain a
    // durable receipt for old_gen, and clear old_gen before spawning new_gen.
    starts.tell(&id, "release");
    settled(starts.start(&id)).await.unwrap();
    let new_gen = state.instances.lock().unwrap()[&id].generation;
    assert_ne!(new_gen, old_gen);
    assert_eq!(state.retirements.live_generations().len(), 1);
    let store = capsem_core::session::spawn_owner::RetirementStore::open(&state.native_retirements_path()).unwrap();
    assert!(store.contains(&old_binding).unwrap());

    let _ = handle_stop(
        crate::tests::operator_actor(),
        State(Arc::clone(&state)),
        Path(id.clone()),
    )
    .await
    .unwrap();
    assert!(state.retirements.wait(&id, new_gen).await.unwrap());
    assert!(state.instances.lock().unwrap().is_empty());
    assert!(
        state.retirements.live_generations().is_empty(),
        "replaced interrupted generation leaked: {:?}",
        state.retirements.live_generations()
    );
    assert!(
        crate::router_runtime::restart::accept_restart(&state, Some(api::ServiceManager::Systemd))
            .await
            .is_ok()
    );
    assert!(state.retirements.wait_exit(&id, old_gen).await.is_err());
}

/// A VM that stopped cleanly holds no slot, so restarting it must not depend
/// on the retirement store lock another VM's delete may be holding.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_after_clean_stop_ignores_a_busy_retirement_store() {
    use capsem_foundation::unix::lock::{self, LockAttempt, LockMode};
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let state = Arc::clone(&starts.state);
    let id = starts.stopped_vm("clean-restart");
    starts.tell(&id, "release");
    settled(starts.start(&id)).await.unwrap();
    let old_gen = state.instances.lock().unwrap()[&id].generation;
    let _ = handle_stop(
        crate::tests::operator_actor(),
        State(Arc::clone(&state)),
        Path(id.clone()),
    )
    .await
    .unwrap();
    assert!(state.retirements.wait(&id, old_gen).await.unwrap());

    let lock_path = state.native_retirements_path().join("retirements.lock");
    let LockAttempt::Acquired(held) = lock::try_acquire(&lock_path, LockMode::Exclusive).unwrap() else {
        panic!("retirements.lock is already held");
    };
    settled(starts.start(&id)).await.unwrap();
    drop(held);
    assert_ne!(state.instances.lock().unwrap()[&id].generation, old_gen);
    starts.finish(&[&id]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saturated_capacity_reconciles_exited_interrupted_generation_and_preserves_live_one() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    for resume_same_vm in [false, true] {
        let starts = Starts::new();
        let state = Arc::clone(&starts.state);
        let occupied = occupy_launch_slots(&state, 1);
        let vm_a = starts.stopped_vm("sat-old");
        let vm_b = starts.stopped_vm("sat-peer");
        let dir_a = state.run_dir.join("persistent").join(&vm_a);
        let (old_gen, old_binding, stdin, pid) = spawn_owned_aborted_reaper(&state, &vm_a, "sat-old", &dir_a).await;

        // While old_gen is alive at 10/10, both peer start and same-VM resume must be refused with 409.
        let target = if resume_same_vm { vm_a.clone() } else { vm_b.clone() };
        starts.tell(&target, "release");
        let denied = settled(starts.start(&target))
            .await
            .expect_err("saturated start must be refused while interrupted child is alive");
        assert_eq!(denied.status, StatusCode::CONFLICT);
        assert!(denied.body.error.contains("concurrent VMs reached (10)"), "{denied:?}");

        // Once old_gen exits, admission at 10/10 reconciles it automatically without manual recovery.
        drop(stdin);
        wait_for_pid_exit(pid).await;
        starts.tell(&target, "release");
        settled(starts.start(&target)).await.unwrap();
        let store = capsem_core::session::spawn_owner::RetirementStore::open(&state.native_retirements_path()).unwrap();
        assert!(store.contains(&old_binding).unwrap());
        assert!(!state.retirements.live_generations().contains(&(vm_a.clone(), old_gen)));
        drop(occupied);
        starts.finish(&[&target]).await;
        assert!(state.retirements.live_generations().is_empty());
        assert!(
            crate::router_runtime::restart::accept_restart(&state, Some(api::ServiceManager::Systemd))
                .await
                .is_ok()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_interrupted_generations_do_not_leak_capacity() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let state = Arc::clone(&starts.state);
    let id = starts.stopped_vm("multi-gen");
    let session_dir = state.run_dir.join("persistent").join(&id);
    let mut old_bindings = Vec::new();
    for step in 0..3 {
        let (old_gen, old_binding, stdin, pid) =
            spawn_owned_aborted_reaper(&state, &id, &format!("multi-gen-{step}"), &session_dir).await;
        drop(stdin);
        wait_for_pid_exit(pid).await;
        old_bindings.push((old_gen, old_binding));
        starts.tell(&id, "release");
        settled(starts.start(&id)).await.unwrap();
        let current_gen = state.instances.lock().unwrap()[&id].generation;
        assert_eq!(state.retirements.live_generations(), vec![(id.clone(), current_gen)]);
        let _ = handle_stop(
            crate::tests::operator_actor(),
            State(Arc::clone(&state)),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert!(state.retirements.wait(&id, current_gen).await.unwrap());
        assert!(state.retirements.live_generations().is_empty());
    }
    let store = capsem_core::session::spawn_owner::RetirementStore::open(&state.native_retirements_path()).unwrap();
    for (old_gen, binding) in old_bindings {
        assert!(store.contains(&binding).unwrap());
        assert!(state.retirements.wait_exit(&id, old_gen).await.is_err());
    }
    assert!(
        crate::router_runtime::restart::accept_restart(&state, Some(api::ServiceManager::Systemd))
            .await
            .is_ok()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_durable_receipt_releases_capacity_only_on_interrupted_transition() {
    use std::process::Stdio;
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let state = Arc::clone(&starts.state);
    let id = starts.stopped_vm("pending-proof");
    let session = state.run_dir.join("persistent").join(&id);
    let gen = capsem_crypto::uuid_v4();
    let binding = capsem_core::managed_sessions::VmBinding::new(id.clone(), gen).unwrap();
    capsem_core::session::spawn_owner::prepare(&session, &binding, std::process::id()).unwrap();
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "managed_sessions::tests::recovery_native_child_fixture",
        "--nocapture",
    ])
    .env("CAPSEM_TEST_RECOVERY_ROOT", &session)
    .env("CAPSEM_TEST_RECOVERY_BINDING", serde_json::to_string(&binding).unwrap())
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    let (mut child, reg) = state.retirements.spawn(&id, gen, &mut cmd).unwrap();
    let stdin = child.stdin.take().unwrap();
    let pid = child.id().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(session.join("spawn-owner.json")).unwrap()).unwrap();
            if record["pid"].as_u64() == Some(u64::from(pid)) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fixture child never acquired SpawnOwner");
    drop(stdin);
    assert!(child.wait().await.unwrap().success());

    // Durable proof obtained while Pending keeps the slot occupied until transition.
    state.persist_native_exit(&session, &binding, false).unwrap();
    assert!(state.retirements.has_live());
    assert_eq!(
        crate::router_runtime::restart::accept_restart(&state, Some(api::ServiceManager::Systemd))
            .await
            .unwrap_err()
            .status,
        StatusCode::CONFLICT
    );

    // Dropping the registration publishes Interrupted and releases the slot immediately.
    drop(reg);
    assert!(!state.retirements.has_live());
    assert!(state.retirements.live_generations().is_empty());
    assert!(
        crate::router_runtime::restart::accept_restart(&state, Some(api::ServiceManager::Systemd))
            .await
            .is_ok()
    );
    assert!(state.retirements.wait_exit(&id, gen).await.is_err());
    assert!(state.retirements.wait(&id, gen).await.is_err());
}

/// An interrupted exit must not block `accept_restart` forever on an idle
/// service with free slots: refuse with `409 Conflict` while the child is still
/// alive, then reconcile and accept once the child has exited without any
/// intervening start, stop or replacement.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interrupted_exit_reconciles_on_accept_restart_once_child_exits() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let state = Arc::clone(&starts.state);
    let id = starts.stopped_vm("restart-after-interrupted");
    let session_dir = state.run_dir.join("persistent").join(&id);
    let (old_gen, old_binding, stdin, pid) =
        spawn_owned_aborted_reaper(&state, &id, "restart-after-interrupted", &session_dir).await;
    assert!(state.instances.lock().unwrap().is_empty());
    assert!(state.retirements.has_live());

    // While the interrupted child is still alive, restart must still be refused.
    assert_eq!(
        crate::router_runtime::restart::accept_restart(&state, Some(api::ServiceManager::Systemd))
            .await
            .unwrap_err()
            .status,
        StatusCode::CONFLICT
    );
    assert!(state.retirements.has_live());
    assert!(state.retirements.has_interrupted());
    assert!(state.lifecycle.admit().is_ok());

    // Once the child exits, accept_restart must reconcile and succeed without
    // any other start, stop or replacement.
    drop(stdin);
    wait_for_pid_exit(pid).await;
    let (status, _) = crate::router_runtime::restart::accept_restart(&state, Some(api::ServiceManager::Systemd))
        .await
        .expect("accept_restart must reconcile exited interrupted generation");
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(!state.retirements.has_live());
    assert!(!state.retirements.has_interrupted());
    assert!(state.retirements.live_generations().is_empty());
    let store = capsem_core::session::spawn_owner::RetirementStore::open(&state.native_retirements_path()).unwrap();
    assert!(store.contains(&old_binding).unwrap());
    assert!(state.retirements.wait_exit(&id, old_gen).await.is_err());
}
