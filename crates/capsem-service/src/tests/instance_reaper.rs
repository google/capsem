use super::*;

#[tokio::test]
async fn vm_shutdown_targets_owned_child_even_when_cached_pid_names_an_unrelated_process() {
    let (state, _dir) = make_test_state_with_tempdir();
    let id = "owned-signal-target";
    let session = state.run_dir.join("sessions").join(id);
    std::fs::create_dir_all(&session).unwrap();
    let child = tokio::process::Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut unrelated = tokio::process::Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    insert_fake_instance_with_session_dir(&state, id, unrelated.id().unwrap(), session.clone());
    let generation = state.instances.lock().unwrap().get(id).unwrap().generation;
    let registration = state.retirements.register(id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        state.clone(),
        state.instance_socket_path(id).unwrap(),
        session,
        registration,
    );
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        shutdown_vm_process(&state, id, ShutdownMode::Discard, Some(generation)),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(result.is_some());
    assert!(
        unrelated.try_wait().unwrap().is_none(),
        "shutdown signaled a cached/recycled PID"
    );
    reaper.await.unwrap();
    assert!(state.retirements.wait(id, generation).await.unwrap());
    unrelated.kill().await.unwrap();
}

#[tokio::test]
async fn vm_shutdown_without_original_child_authority_cannot_acknowledge_exit() {
    let (state, _dir) = make_test_state_with_tempdir();
    let id = "missing-child-authority";
    let session = state.run_dir.join("sessions").join(id);
    std::fs::create_dir_all(&session).unwrap();
    let mut unrelated = tokio::process::Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    insert_fake_instance_with_session_dir(&state, id, unrelated.id().unwrap(), session.clone());
    let generation = state.instances.lock().unwrap().get(id).unwrap().generation;
    let result = shutdown_vm_process(&state, id, ShutdownMode::Discard, Some(generation)).await;
    assert!(matches!(result, Err(ref e) if e.status == StatusCode::SERVICE_UNAVAILABLE));
    assert!(unrelated.try_wait().unwrap().is_none());
    assert!(session.exists(), "unknown exit must not remove owned session bytes");
    assert!(
        state.instances.lock().unwrap().contains_key(id),
        "unknown owner cannot claim the instance"
    );
    unrelated.kill().await.unwrap();
}

#[tokio::test]
async fn service_shutdown_uses_original_child_owner_before_removing_session_bytes() {
    let (state, _dir) = make_test_state_with_tempdir();
    let launch = state.lifecycle.admit().unwrap();
    let id = "service-owned-shutdown";
    let session = state.run_dir.join("sessions").join(id);
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(session.join("marker"), b"original").unwrap();
    let child = tokio::process::Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut unrelated = tokio::process::Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let shutdown = {
        let state = state.clone();
        tokio::spawn(async move { kill_all_vm_processes(&state).await })
    };
    capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("shutdown-seals-admission", std::time::Duration::from_secs(1)),
        || std::future::ready(state.lifecycle.admit().is_err().then_some(())),
    )
    .await
    .unwrap();
    assert!(!shutdown.is_finished(), "shutdown missed the admitted original worker");
    insert_fake_instance_with_session_dir(&state, id, unrelated.id().unwrap(), session.clone());
    let generation = state.instances.lock().unwrap().get(id).unwrap().generation;
    let registration = state.retirements.register(id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        state.clone(),
        state.instance_socket_path(id).unwrap(),
        session.clone(),
        registration,
    );
    drop(launch);
    tokio::time::timeout(std::time::Duration::from_secs(4), shutdown)
        .await
        .unwrap()
        .unwrap();
    assert!(
        unrelated.try_wait().unwrap().is_none(),
        "service stop targeted unrelated cached PID"
    );
    reaper.await.unwrap();
    assert!(state.retirements.wait(id, generation).await.unwrap());
    assert!(!session.exists());
    unrelated.kill().await.unwrap();
}

/// It used to sleep half a second between two signals it had nobody to send
/// to. On the paused clock any sleep at all shows.
#[tokio::test(start_paused = true)]
async fn a_service_without_vms_stops_without_waiting() {
    let (state, _dir) = make_test_state_with_tempdir();
    let started = tokio::time::Instant::now();
    assert!(kill_all_vm_processes(&state).await.is_empty());
    assert_eq!(started.elapsed(), std::time::Duration::ZERO);
}

#[tokio::test]
async fn generation_retirement_waits_for_reaper_after_instance_map_removal() {
    let (state, _dir) = make_test_state_with_tempdir();
    let id = "retirement-owner";
    let session = state.run_dir.join("sessions").join(id);
    std::fs::create_dir_all(&session).unwrap();
    let uds = state.instance_socket_path(id).unwrap();
    std::fs::create_dir_all(uds.parent().unwrap()).unwrap();
    std::fs::write(uds.with_extension("ready"), b"original").unwrap();
    let child = tokio::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    insert_fake_instance_with_session_dir(&state, id, child.id().unwrap(), session.clone());
    let generation = state.instances.lock().unwrap().get(id).unwrap().generation;
    let retirement = state.retirements.register(id, generation).unwrap();
    let resume = state.lifecycle.vz.write().await;
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        Arc::clone(&state),
        uds.clone(),
        session.clone(),
        retirement,
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while state.instances.lock().unwrap().contains_key(id) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let completion = {
        let state = Arc::clone(&state);
        tokio::spawn(async move { state.retirements.wait(id, generation).await })
    };
    tokio::task::yield_now().await;
    assert!(!completion.is_finished(), "map removal is not completed retirement");
    assert!(uds.with_extension("ready").exists());
    drop(resume);
    reaper.await.unwrap();
    assert!(completion.await.unwrap().unwrap());
    assert!(
        state.retirements.wait(id, generation).await.unwrap(),
        "a later reconciliation sees the same completed generation"
    );
    assert!(!uds.with_extension("ready").exists());
    assert!(!session.exists(), "clean guest exit must delete an ephemeral session");
}

#[tokio::test]
async fn aborted_reaper_never_reports_generation_retired() {
    let (state, _dir) = make_test_state_with_tempdir();
    let id = "aborted-retirement";
    let child = tokio::process::Command::new("sh")
        .args(["-c", "exec sleep 30"])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    insert_fake_instance_with_session_dir(&state, id, child.id().unwrap(), state.run_dir.join("sessions").join(id));
    let generation = state.instances.lock().unwrap().get(id).unwrap().generation;
    let retirement = state.retirements.register(id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        Arc::clone(&state),
        state.instance_socket_path(id).unwrap(),
        state.run_dir.join("sessions").join(id),
        retirement,
    );
    reaper.abort();
    assert!(reaper.await.unwrap_err().is_cancelled());
    assert!(state.retirements.wait(id, generation).await.is_err());
}

#[test]
fn provision_persistent_validates_name() {
    let state = make_test_state();
    let result = state.provision_sandbox(ProvisionOptions {
        environment: None,
        id: "../evil",
        name: "../evil",
        ram_mb: 2048,
        cpus: 2,
        scratch_disk_size_gb: 16,
        version_override: None,
        persistent: true,
        env: None,
        labels: None,
        from: None,
        description: None,
    });
    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("must start with") || err.contains("must contain only"),
        "expected name validation error, got: {err}"
    );
    state
        .lifecycle
        .begin_restart(|| !state.instances.lock().unwrap().is_empty())
        .unwrap();
}

#[test]
fn accepted_restart_refuses_both_launch_paths_before_any_session_mutation() {
    let (state, _dir) = make_test_state_with_tempdir();
    state
        .lifecycle
        .begin_restart(|| !state.instances.lock().unwrap().is_empty())
        .unwrap();
    let provision = state.provision_sandbox(ProvisionOptions {
        environment: None,
        id: "never-started",
        name: "never-started",
        ram_mb: 2048,
        cpus: 2,
        scratch_disk_size_gb: 16,
        version_override: None,
        persistent: true,
        env: None,
        labels: None,
        from: None,
        description: None,
    });
    let resume = state.resume_sandbox("never-started", None, None, None);
    for error in [provision.unwrap_err(), resume.unwrap_err()] {
        assert_eq!(
            error.downcast_ref::<capsem_service::lifecycle::RestartDenied>(),
            Some(&capsem_service::lifecycle::RestartDenied::AlreadyRequested),
        );
    }
    assert!(state.instances.lock().unwrap().is_empty());
    assert!(!state.persistent_registry.lock().unwrap().contains("never-started"));
    assert!(!state.run_dir.join("persistent/never-started").exists());
    assert!(!state.run_dir.join("sessions/never-started").exists());
}

#[test]
fn child_reapers_start_after_instance_registration() {
    for (function, body) in [
        ("provision_sandbox", include_str!("../vm_lifecycle/provision.rs")),
        ("resume_sandbox", include_str!("../vm_lifecycle/resume_process.rs")),
    ] {
        let insertion = body
            .find("instances.insert(")
            .expect("launch function registers its instance");
        let reaper = body
            .find("instance_reaper::spawn_exit_reaper(")
            .expect("launch function starts its child reaper");

        assert!(
            insertion < reaper,
            "{function} must publish the instance before its child reaper can run"
        );
    }
}

/// There is one child reaper. The resume path had its own, which removed the
/// instance and nothing else: no session-index stop, no checkpoint or defunct
/// bookkeeping in the persistent registry, no crash evidence. A resumed
/// persistent VM that suspended again was never marked suspended, and one
/// that crashed was never marked defunct.
#[test]
fn the_resume_path_has_no_reaper_of_its_own() {
    let source = include_str!("../instance_reaper.rs");
    assert!(
        !source.contains("fn spawn_resume"),
        "every capsem-process child exits through spawn_exit_reaper"
    );
}

/// Run one crashing owner of a named VM through the reaper and return the
/// registry entry it leaves.
async fn registry_entry_after_crash(script: &str, logs: &[(&str, &str)]) -> PersistentVmEntry {
    registry_entry_after_crash_with(script, logs, |_, _| ()).await
}

/// `gone` runs once, when the owner's process has disappeared and before its
/// reaper has recorded anything.
async fn registry_entry_after_crash_with(
    script: &str,
    logs: &[(&str, &str)],
    gone: impl FnOnce(&Arc<ServiceState>, &str),
) -> PersistentVmEntry {
    let (state, _dir) = make_test_state_with_tempdir();
    let session_dir = state.run_dir.join("persistent").join("crash-vm");
    for (name, content) in logs {
        let path = session_dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let entry = test_persistent_entry("crashy", session_dir.clone());
    let id = entry.id.clone();
    state.persistent_registry.lock().unwrap().register(entry).unwrap();
    let uds_path = state.run_dir.join("instances").join(format!("{id}.sock"));

    let child = tokio::process::Command::new("sh")
        .args(["-c", script])
        .spawn()
        .expect("spawn a child that crashes");
    let pid = child.id().unwrap();
    insert_fake_instance_with_session_dir(&state, &id, pid, session_dir.clone());
    let generation = state.instances.lock().unwrap()[&id].generation;
    let retirement = state.retirements.register(&id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.clone(),
        "crashy".to_string(),
        Arc::clone(&state),
        uds_path,
        session_dir,
        retirement,
    );
    let mut probe = crate::process_control::ProcessProbe::new("test");
    while !probe.is_gone(pid) {
        tokio::task::yield_now().await;
    }
    gone(&state, &id);
    tokio::time::timeout(std::time::Duration::from_secs(10), reaper)
        .await
        .unwrap()
        .unwrap();
    assert!(!state.instances.lock().unwrap().contains_key(&id));
    let entry = state.persistent_registry.lock().unwrap().get("crashy").cloned();
    entry.expect("entry survives the crash")
}

#[tokio::test]
async fn the_reaper_marks_a_vm_whose_boot_log_is_fatal_defunct() {
    let entry = registry_entry_after_crash("exit 3", &[("process.log", "Kernel panic - not syncing\n")]).await;
    assert!(entry.defunct, "a boot that cannot succeed must mark the VM defunct");
    assert!(!entry.suspended);
    assert!(
        entry
            .last_error
            .as_deref()
            .is_some_and(|tail| tail.contains("Kernel panic")),
        "last_error carries the fatal log: {:?}",
        entry.last_error
    );
}

/// Killing the owner of a healthy VM, as the kernel does when memory runs out,
/// says nothing against its disk. Defunct cannot start again and a plain purge
/// deletes it, so only a fatal boot log may set it.
#[tokio::test]
async fn a_killed_vm_owner_leaves_its_session_stopped_and_says_why() {
    let entry = registry_entry_after_crash("kill -9 $$", &[("process.log", "vsock: listener ready\n")]).await;
    assert!(!entry.defunct, "a killed owner must leave the VM startable");
    assert!(!entry.suspended);
    assert!(
        entry
            .last_error
            .as_deref()
            .is_some_and(|tail| tail.contains("listener ready")),
        "last_error carries the process log tail: {:?}",
        entry.last_error
    );
}

/// The sweep of dead records runs every five seconds. When it met a VM in the
/// moment between its exit and its reaper's record, it removed the instance,
/// and the reaper then took the crash for a requested stop: the sandbox was
/// listed as stopped with no reason.
#[tokio::test]
async fn a_sweep_during_exit_cleanup_does_not_lose_the_reason() {
    let entry = registry_entry_after_crash_with(
        "kill -9 $$",
        &[("process.log", "vsock: listener ready\n")],
        |state, id| {
            assert!(
                state.instances.lock().unwrap().contains_key(id),
                "the reaper finished before the sweep could meet its record"
            );
            state.cleanup_stale_instances();
        },
    )
    .await;
    assert!(
        entry
            .last_error
            .as_deref()
            .is_some_and(|tail| tail.contains("the VM owner was killed")),
        "the crash lost its reason: {:?}",
        entry.last_error
    );
}

/// A reaper that gave up leaves nobody else to remove the dead record.
#[tokio::test]
async fn a_sweep_removes_a_dead_record_whose_reaper_gave_up() {
    let (state, _dir) = make_test_state_with_tempdir();
    insert_fake_instance(&state, "abandoned", 99_999_999);
    let generation = state.instances.lock().unwrap()["abandoned"].generation;
    let retirement = state.retirements.register("abandoned", generation).unwrap();
    state.cleanup_stale_instances();
    assert!(state.instances.lock().unwrap().contains_key("abandoned"));
    drop(retirement);
    state.cleanup_stale_instances();
    assert!(!state.instances.lock().unwrap().contains_key("abandoned"));
}

/// 0.8.0 marked every crashed VM defunct. A service that starts over such a
/// registry keeps only the marks the boot log proves.
#[test]
fn startup_releases_vms_marked_defunct_without_a_fatal_boot_log() {
    let (state, _dir) = make_test_state_with_tempdir();
    for (name, log) in [("killed", "vsock: listener ready\n"), ("panicked", "Kernel panic\n")] {
        let session_dir = state.run_dir.join("persistent").join(name);
        std::fs::create_dir_all(&session_dir).unwrap();
        std::fs::write(session_dir.join("process.log"), log).unwrap();
        let mut entry = test_persistent_entry(name, session_dir);
        entry.id = name.into();
        entry.defunct = true;
        entry.last_error = Some(log.into());
        state.persistent_registry.lock().unwrap().register(entry).unwrap();
    }

    state.release_unproven_defunct();

    let saved = PersistentRegistry::load(state.run_dir.join("persistent_registry.json")).unwrap();
    assert!(!saved.get("killed").unwrap().defunct);
    assert!(saved.get("killed").unwrap().last_error.is_some(), "the reason is kept");
    assert!(saved.get("panicked").unwrap().defunct);
}

#[tokio::test]
async fn exit_cleanup_waits_for_resume_and_preserves_the_replacement() {
    let (state, _dir) = make_test_state_with_tempdir();
    let session_dir = state.run_dir.join("persistent/resume-vm");
    std::fs::create_dir_all(&session_dir).unwrap();
    let entry = test_persistent_entry("resume-vm", session_dir.clone());
    let id = entry.id.clone();
    state
        .persistent_registry
        .lock()
        .unwrap()
        .data
        .vms
        .insert("resume-vm".into(), entry);
    let uds_path = state.instance_socket_path(&id).unwrap();
    std::fs::create_dir_all(uds_path.parent().unwrap()).unwrap();

    let resume = state.lifecycle.vz.write().await;
    let child = tokio::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    insert_fake_instance_with_session_dir(&state, &id, pid, session_dir.clone());
    let retirement_id: &str = id.as_ref();
    let generation = state
        .instances
        .lock()
        .unwrap()
        .get(retirement_id)
        .filter(|instance| Some(instance.pid) == child.id())
        .map(|instance| instance.generation)
        .unwrap_or_else(uuid::Uuid::new_v4);
    let retirement = state.retirements.register(retirement_id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.clone(),
        "resume-vm".into(),
        Arc::clone(&state),
        uds_path.clone(),
        session_dir.clone(),
        retirement,
    );
    assert!(
        wait_for_process_exit(&state, &id, generation, std::time::Duration::from_secs(5))
            .await
            .unwrap()
    );
    let blocked_during_resume = !reaper.is_finished();

    // A warm-restore fallback can replace the exited child while holding the
    // exclusive lifecycle lock. The old reaper must recognize its successor.
    insert_fake_instance_with_session_dir(&state, &id, std::process::id(), session_dir.clone());
    let db_path = session_dir.join("session.db");
    tokio::task::spawn_blocking(move || {
        capsem_logger::DbWriter::open(&db_path, 16).unwrap().shutdown_blocking();
    })
    .await
    .unwrap();
    let db_handle = state.register_session_db_handle(&id, &session_dir).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(&uds_path).unwrap();
    std::fs::write(uds_path.with_extension("ready"), "replacement").unwrap();
    drop(resume);
    tokio::time::timeout(std::time::Duration::from_secs(10), reaper)
        .await
        .unwrap()
        .unwrap();
    assert!(
        blocked_during_resume,
        "exit cleanup must wait until restore releases its lifecycle lock"
    );
    assert_eq!(
        state.instances.lock().unwrap().get(&id).unwrap().pid,
        std::process::id()
    );
    assert!(
        Arc::ptr_eq(state.session_db_handles.lock().unwrap().get(&id).unwrap(), &db_handle,),
        "old cleanup unregistered the replacement's logger-owned DB handle"
    );
    assert!(
        std::os::unix::net::UnixStream::connect(&uds_path).is_ok(),
        "old cleanup unlinked the replacement socket"
    );
    assert_eq!(
        std::fs::read_to_string(uds_path.with_extension("ready")).unwrap(),
        "replacement"
    );
    drop(listener);
}

#[tokio::test]
async fn a_crashed_restore_reports_exit_before_the_resume_lock_is_released() {
    let (state, _dir) = make_test_state_with_tempdir();
    let id = "crashed-restore";
    let session_dir = state.run_dir.join("persistent").join(id);
    std::fs::create_dir_all(&session_dir).unwrap();
    let uds_path = state.instance_socket_path(id).unwrap();
    let resume = state.lifecycle.vz.write().await;
    let child = tokio::process::Command::new("sh")
        .args(["-c", "exit 3"])
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    insert_fake_instance_with_session_dir(&state, id, pid, session_dir.clone());
    let retirement_id: &str = id;
    let generation = state
        .instances
        .lock()
        .unwrap()
        .get(retirement_id)
        .filter(|instance| Some(instance.pid) == child.id())
        .map(|instance| instance.generation)
        .unwrap_or_else(uuid::Uuid::new_v4);
    let retirement = state.retirements.register(retirement_id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        Arc::clone(&state),
        uds_path.clone(),
        session_dir,
        retirement,
    );
    assert!(
        wait_for_process_exit(&state, id, generation, std::time::Duration::from_secs(5))
            .await
            .unwrap()
    );
    let result = wait_for_vm_ready(&uds_path, 1, Some(&state), Some(id)).await;
    drop(resume);
    tokio::time::timeout(std::time::Duration::from_secs(10), reaper)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err(), "capsem-process exited before signalling ready");
}

#[tokio::test]
async fn an_already_replaced_child_cannot_claim_the_new_instance() {
    let (state, _dir) = make_test_state_with_tempdir();
    let id = "already-replaced";
    let session_dir = state.run_dir.join("persistent").join(id);
    std::fs::create_dir_all(&session_dir).unwrap();
    let uds_path = state.instance_socket_path(id).unwrap();
    std::fs::create_dir_all(uds_path.parent().unwrap()).unwrap();
    let child = tokio::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    insert_fake_instance_with_session_dir(&state, id, std::process::id(), session_dir.clone());
    let listener = std::os::unix::net::UnixListener::bind(&uds_path).unwrap();
    let retirement_id: &str = id;
    let generation = state
        .instances
        .lock()
        .unwrap()
        .get(retirement_id)
        .filter(|instance| Some(instance.pid) == child.id())
        .map(|instance| instance.generation)
        .unwrap_or_else(uuid::Uuid::new_v4);
    let retirement = state.retirements.register(retirement_id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        Arc::clone(&state),
        uds_path.clone(),
        session_dir,
        retirement,
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), reaper)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.instances.lock().unwrap().get(id).unwrap().pid, std::process::id());
    assert!(std::os::unix::net::UnixStream::connect(&uds_path).is_ok());
    drop(listener);
}

#[tokio::test]
async fn stale_reaper_cannot_remove_replacement_with_the_same_pid() {
    let (state, _dir) = make_test_state_with_tempdir();
    let id = "same-pid-replacement";
    let session_dir = state.run_dir.join("sessions").join(id);
    std::fs::create_dir_all(&session_dir).unwrap();
    let uds_path = state.instance_socket_path(id).unwrap();
    std::fs::create_dir_all(uds_path.parent().unwrap()).unwrap();
    let child = tokio::process::Command::new("sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    insert_fake_instance_with_session_dir(&state, id, pid, session_dir.clone());
    let original = state.instances.lock().unwrap().get(id).unwrap().generation;
    let retirement_id: &str = id;
    let generation = state
        .instances
        .lock()
        .unwrap()
        .get(retirement_id)
        .filter(|instance| Some(instance.pid) == child.id())
        .map(|instance| instance.generation)
        .unwrap_or_else(uuid::Uuid::new_v4);
    let retirement = state.retirements.register(retirement_id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        Arc::clone(&state),
        uds_path.clone(),
        session_dir.clone(),
        retirement,
    );
    // The current-thread runtime has not polled the reaper yet. Reusing the
    // PID models the ABA that a PID comparison alone cannot distinguish.
    insert_fake_instance_with_session_dir(&state, id, pid, session_dir);
    let replacement = state.instances.lock().unwrap().get(id).unwrap().generation;
    assert_ne!(original, replacement);
    let listener = std::os::unix::net::UnixListener::bind(&uds_path).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), reaper)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.instances.lock().unwrap().get(id).unwrap().generation, replacement);
    assert!(std::os::unix::net::UnixStream::connect(&uds_path).is_ok());
    drop(listener);
}

#[tokio::test]
async fn failed_resume_teardown_clears_running_instance() {
    let (state, _dir) = make_test_state_with_tempdir();
    let vm_id = new_persistent_vm_id();
    let session_dir = state.run_dir.join("persistent").join(&vm_id);
    std::fs::create_dir_all(&session_dir).unwrap();
    let uds_path = state.run_dir.join("instances").join(format!("{vm_id}.sock"));
    std::fs::create_dir_all(uds_path.parent().unwrap()).unwrap();
    std::fs::write(&uds_path, b"stale socket").unwrap();
    std::fs::write(uds_path.with_extension("ready"), b"stale ready").unwrap();

    let child = tokio::process::Command::new("sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let generation = capsem_crypto::uuid_v4();
    state.instances.lock().unwrap().insert(
        vm_id.clone(),
        InstanceInfo {
            environment: None,
            terminal: None,
            browser_request: None,
            browser_revision: 0,
            credential_login: None,
            pending_credentials: Vec::new(),
            id: vm_id.clone(),
            name: "resume-vm".into(),
            uds_path: uds_path.clone(),
            session_dir: session_dir.clone(),
            pid: child.id().unwrap(),
            generation,
            persistent: true,
            ..test_instance()
        },
    );

    let retirement = state.retirements.register(&vm_id, generation).unwrap();
    let guard = state.lifecycle.vz.write().await;
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        vm_id.clone(),
        "resume-vm".into(),
        state.clone(),
        uds_path.clone(),
        session_dir,
        retirement,
    );
    stop_failed_resume_process_under_lock(&state, &vm_id, generation)
        .await
        .unwrap();
    assert!(state.retirements.wait_exit(&vm_id, generation).await.unwrap());
    drop(guard);
    reaper.await.unwrap();

    assert!(
        !state.instances.lock().unwrap().contains_key(&vm_id),
        "failed resume must not remain registered as running"
    );
    assert!(!uds_path.exists(), "stale UDS socket should be removed");
    assert!(
        !uds_path.with_extension("ready").exists(),
        "stale ready sentinel should be removed"
    );
}

/// Linux counterpart to `exit_cleanup_waits_for_resume_and_preserves_the_replacement`.
/// Note: this covers the exit-cleanup lock against `lifecycle.start(&id)`; it
/// does not change the pre-existing `cancel_and_wait(&id)` ordering before the lock.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn exit_cleanup_waits_for_start_and_preserves_the_replacement() {
    let (state, _dir) = make_test_state_with_tempdir();
    let id = "start-replace-vm".to_owned();
    let session_dir = state.run_dir.join("sessions").join(&id);
    std::fs::create_dir_all(&session_dir).unwrap();
    let uds_path = state.run_dir.join(format!("{id}.sock"));
    let child = tokio::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("sleep 0.05")
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    insert_fake_instance_with_session_dir(&state, &id, pid, session_dir.clone());
    let generation = state.instances.lock().unwrap().get(&id).unwrap().generation;
    let retirement = state.retirements.register(&id, generation).unwrap();
    let start = state.lifecycle.start(&id).await;
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.clone(),
        "start-replace-vm".into(),
        Arc::clone(&state),
        uds_path.clone(),
        session_dir.clone(),
        retirement,
    );
    assert!(
        wait_for_process_exit(&state, &id, generation, std::time::Duration::from_secs(5))
            .await
            .unwrap()
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.lifecycle.vm_lock_strong_count(&id) < 2 {
            assert!(!reaper.is_finished(), "reaper finished before acquiring start lock");
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reaper never queued on the VM lock");

    insert_fake_instance_with_session_dir(&state, &id, std::process::id(), session_dir.clone());
    let db_path = session_dir.join("session.db");
    tokio::task::spawn_blocking(move || {
        capsem_logger::DbWriter::open(&db_path, 16).unwrap().shutdown_blocking();
    })
    .await
    .unwrap();
    let db_handle = state.register_session_db_handle(&id, &session_dir).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(&uds_path).unwrap();
    std::fs::write(uds_path.with_extension("ready"), "replacement").unwrap();
    drop(start);
    tokio::time::timeout(std::time::Duration::from_secs(10), reaper)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        state.instances.lock().unwrap().get(&id).unwrap().pid,
        std::process::id()
    );
    assert!(
        Arc::ptr_eq(state.session_db_handles.lock().unwrap().get(&id).unwrap(), &db_handle),
        "old cleanup unregistered the replacement's logger-owned DB handle"
    );
    assert!(
        std::os::unix::net::UnixStream::connect(&uds_path).is_ok(),
        "old cleanup unlinked the replacement socket"
    );
    assert_eq!(
        std::fs::read_to_string(uds_path.with_extension("ready")).unwrap(),
        "replacement"
    );
    drop(listener);
}

/// When VM A exits and its display name is immediately reused by a new VM B
/// whose start overlaps A's delayed reaper, A's reaper must neither settle nor
/// overwrite B's persistent registry entry.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn delayed_reaper_does_not_touch_new_vm_reusing_the_same_name_during_start() {
    let (state, _dir) = make_test_state_with_tempdir();
    let old_dir = state.run_dir.join("sessions/old-vm-a");
    let new_dir = state.run_dir.join("sessions/new-vm-b");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::create_dir_all(&new_dir).unwrap();

    let mut entry_b = test_persistent_entry("reused-name", new_dir.clone());
    entry_b.id = "new-vm-b".into();
    entry_b.suspended = true;
    entry_b.checkpoint_path = Some(RESUME_CHECKPOINT_NAME.to_string());
    state.persistent_registry.lock().unwrap().register(entry_b).unwrap();

    let child_a = tokio::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("sleep 0.05")
        .spawn()
        .unwrap();
    let child_a_pid = child_a.id().unwrap();
    insert_fake_instance_with_session_dir(&state, "old-vm-a", child_a_pid, old_dir.clone());
    let generation_a = {
        let mut instances = state.instances.lock().unwrap();
        let instance = instances.get_mut("old-vm-a").unwrap();
        instance.persistent = true;
        let generation = instance.generation;
        drop(instances);
        generation
    };
    let retirement_a = state.retirements.register("old-vm-a", generation_a).unwrap();

    let start_b = state.lifecycle.start("new-vm-b").await;
    let reaper_a = crate::instance_reaper::spawn_exit_reaper(
        child_a,
        "old-vm-a".into(),
        "reused-name".into(),
        Arc::clone(&state),
        state.run_dir.join("old-vm-a.sock"),
        old_dir.clone(),
        retirement_a,
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), reaper_a)
        .await
        .expect("old VM A's reaper should not wait on new VM B's start")
        .unwrap();
    assert!(
        old_dir.exists(),
        "old VM A's dir must not be moved into new VM B's slot"
    );
    assert!(new_dir.exists());
    let registry = state.persistent_registry.lock().unwrap();
    let entry = registry.get("reused-name").unwrap();
    assert_eq!(entry.id, "new-vm-b");
    assert_eq!(entry.session_dir, new_dir);
    assert!(entry.suspended, "old VM A's reaper cleared new VM B's suspended state");
    assert_eq!(entry.checkpoint_path.as_deref(), Some(RESUME_CHECKPOINT_NAME));
    drop(registry);
    drop(start_b);
}

#[test]
fn boot_fatal_matching_ignores_guest_output_that_merely_mentions_a_panic() {
    // serial.log is guest-controlled: workload output discussing a panic
    // must not mark the VM defunct (start refused, plain purge deletes).
    for tail in [
        "agent: investigating a Kernel panic in the docs\nall tests passed\n",
        "grep found: Stale file handle\n",
        "notes on failed to verify upper root origin handling\n",
        "vsock: listener ready\n",
    ] {
        assert!(!is_boot_fatal_log_tail(tail), "must not match: {tail:?}");
    }
    for tail in [
        "Kernel panic - not syncing: Attempted to kill init! exitcode=0x00000001\n",
        "[   12.345678] Kernel panic - not syncing: No working init found\n",
        "[capsem-init] FATAL: overlayfs mount failed -- aborting\n",
        "FATAL: overlayfs mount failed: Stale file handle\n",
        "overlayfs: failed to verify upper root origin\n",
    ] {
        assert!(is_boot_fatal_log_tail(tail), "must match: {tail:?}");
    }
}

/// Once the owner recorded a completed boot, not even the kernel's own words
/// on the console are a boot failure: a workload can print them.
#[tokio::test]
async fn a_guest_that_booted_cannot_print_itself_defunct() {
    let panic = "Kernel panic - not syncing: Attempted to kill init!\n";
    let booted = [
        ("logs/serial.log", panic),
        ("process.log", panic),
        ("owner/boot-completed", "booted\n"),
    ];
    let entry = registry_entry_after_crash("kill -9 $$", &booted).await;
    assert!(
        !entry.defunct,
        "console output after a good boot must not block the next start"
    );

    // The owner empties the record before each boot, so a boot that then fails counts.
    let failed = [("process.log", panic), ("owner/boot-completed", "")];
    assert!(registry_entry_after_crash("exit 3", &failed).await.defunct);
}
