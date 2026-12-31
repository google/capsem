use super::*;
use capsem_foundation::unix::process::{Signal, SignalOutcome};
use std::time::Duration;

#[tokio::test]
async fn generation_retirement_waits_for_positive_broker_cleanup_after_native_exit() {
    use futures::FutureExt as _;
    let owner = std::sync::Arc::new(Retirements::default());
    let generation = capsem_crypto::uuid_v4();
    let (release, released) = oneshot::channel();
    let broker = tokio::spawn(async move {
        released.await.unwrap();
        crate::upstream_broker::BrokerCompletion {
            cleanup_confirmed: true,
            protocol_result: Ok(()),
        }
    });
    let mut registration = owner.register("vm", generation).unwrap().with_brokers([broker]);
    let mut child = tokio::process::Command::new("/usr/bin/true")
        .env_clear()
        .spawn()
        .unwrap();
    let reaper = tokio::spawn(async move {
        registration.wait_child(&mut child).await.unwrap();
        registration.complete();
    });
    assert!(owner.wait_exit("vm", generation).await.unwrap());
    assert!(
        owner.wait("vm", generation).now_or_never().is_none(),
        "native exit alone acknowledged broker cleanup"
    );
    release.send(()).unwrap();
    assert!(owner.wait("vm", generation).await.unwrap());
    reaper.await.unwrap();
}

#[tokio::test]
async fn unconfirmed_broker_cleanup_cannot_complete_generation_retirement() {
    let owner = Retirements::default();
    let generation = capsem_crypto::uuid_v4();
    let broker = tokio::spawn(async {
        crate::upstream_broker::BrokerCompletion {
            cleanup_confirmed: false,
            protocol_result: Ok(()),
        }
    });
    let mut registration = owner.register("vm", generation).unwrap().with_brokers([broker]);
    let mut child = tokio::process::Command::new("/usr/bin/true")
        .env_clear()
        .spawn()
        .unwrap();
    assert!(registration.wait_child(&mut child).await.is_err());
    drop(registration);
    assert!(owner.wait_exit("vm", generation).await.unwrap());
    assert!(
        owner.wait("vm", generation).await.is_err(),
        "unconfirmed MCP cleanup acknowledged as complete"
    );
}

fn sleeper() -> tokio::process::Child {
    tokio::process::Command::new("sleep")
        .arg("30")
        .env_clear()
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

#[tokio::test]
async fn revocation_callback_runs_while_original_child_pid_is_reserved() {
    let owner = Retirements::default();
    let generation = capsem_crypto::uuid_v4();
    let mut registration = owner.register("vm", generation).unwrap();
    let mut child = tokio::process::Command::new("sh")
        .args(["-c", "exit 11"])
        .spawn()
        .unwrap();
    let pid = ProcessId::try_from(child.id().unwrap()).unwrap();
    let (status, ()) = registration
        .wait_child_before_reap(&mut child, || {
            assert!(
                process::child_has_exited(pid).unwrap(),
                "revocation must precede native reap"
            );
            assert!(
                owner.is_live("vm", generation).unwrap(),
                "exit is unpublished before revocation"
            );
        })
        .await
        .unwrap();
    assert_eq!(status.code(), Some(11));
    assert!(owner.wait_exit("vm", generation).await.unwrap());
    registration.complete();
}

#[tokio::test]
async fn owned_child_exit_precedes_full_retirement_and_stale_signals_do_not_retarget() {
    let owner = std::sync::Arc::new(Retirements::default());
    let old_generation = capsem_crypto::uuid_v4();
    let mut registration = owner.register("vm", old_generation).unwrap();
    let mut child = sleeper();
    assert!(owner.is_live("vm", old_generation).unwrap());
    let (released, release) = tokio::sync::oneshot::channel();
    let reaper = tokio::spawn(async move {
        let result = registration.wait_child(&mut child).await.unwrap();
        assert!(!result.success());
        release.await.unwrap();
        registration.complete();
    });
    assert!(owner
        .signal("vm", capsem_crypto::uuid_v4(), Signal::Kill)
        .await
        .is_err());
    assert_eq!(
        owner.signal("vm", old_generation, Signal::Kill).await.unwrap(),
        SignalOutcome::Delivered
    );
    assert!(owner.wait_exit("vm", old_generation).await.unwrap());
    assert!(!owner.is_live("vm", old_generation).unwrap());
    let full = {
        let owner = owner.clone();
        tokio::spawn(async move { owner.wait("vm", old_generation).await })
    };
    tokio::task::yield_now().await;
    assert!(!full.is_finished(), "child exit is not session retirement");
    let new_generation = capsem_crypto::uuid_v4();
    let mut new_registration = owner.register("vm", new_generation).unwrap();
    let mut replacement = sleeper();
    assert_eq!(
        owner.signal("vm", old_generation, Signal::Kill).await.unwrap(),
        SignalOutcome::Gone
    );
    assert!(
        replacement.try_wait().unwrap().is_none(),
        "stale signal killed replacement"
    );
    let replacement_owner = tokio::spawn(async move {
        new_registration.wait_child(&mut replacement).await.unwrap();
        new_registration.complete();
    });
    owner.signal("vm", new_generation, Signal::Kill).await.unwrap();
    replacement_owner.await.unwrap();
    released.send(()).unwrap();
    reaper.await.unwrap();
    assert!(full.await.unwrap().unwrap());
}

#[tokio::test]
async fn interrupted_reaper_is_not_exit_or_signal_authority() {
    let owner = Retirements::default();
    let generation = capsem_crypto::uuid_v4();
    let registration = owner.register("vm", generation).unwrap();
    drop(registration);
    assert!(owner.wait_exit("vm", generation).await.is_err());
    assert!(owner.signal("vm", generation, Signal::Kill).await.is_err());
    assert!(owner.wait("vm", generation).await.is_err());
    assert!(
        owner.wait_exit("missing", generation).await.is_err(),
        "absence is not exit"
    );
}

#[tokio::test]
async fn owned_signal_outlives_its_waiter_and_requires_the_original_generation() {
    let owner = std::sync::Arc::new(Retirements::default());
    let generation = capsem_crypto::uuid_v4();
    let mut registration = owner.register("vm", generation).unwrap();
    let mut child = sleeper();
    let request = {
        let owner = owner.clone();
        tokio::spawn(async move { owner.signal("vm", generation, Signal::Kill).await })
    };
    tokio::time::timeout(Duration::from_secs(1), async {
        while registration.signals.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    let status = tokio::time::timeout(Duration::from_secs(1), registration.wait_child(&mut child))
        .await
        .unwrap()
        .unwrap();
    assert!(!status.success());
    registration.complete();
    assert!(owner.wait_exit("vm", generation).await.unwrap());
}

#[tokio::test]
async fn observed_native_spawn_failure_has_positive_no_child_retirement() {
    let owner = Retirements::default();
    let generation = capsem_crypto::uuid_v4();
    let directory = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new(directory.path().join("missing-binary"));
    let mut unrelated = sleeper();
    assert!(owner.spawn("failed", generation, &mut command).is_err());
    assert!(owner.wait_exit("failed", generation).await.unwrap());
    assert!(owner.wait("failed", generation).await.unwrap());
    assert!(!owner.is_live("failed", generation).unwrap());
    assert_eq!(
        owner.signal("failed", generation, Signal::Kill).await.unwrap(),
        SignalOutcome::Gone
    );
    assert!(unrelated.try_wait().unwrap().is_none());
    unrelated.kill().await.unwrap();
}

#[tokio::test]
async fn post_spawn_failure_reaps_owned_child_before_publishing_retirement() {
    let owner = Retirements::default();
    let generation = capsem_crypto::uuid_v4();
    let mut command = tokio::process::Command::new("sleep");
    command.arg("30").env_clear().kill_on_drop(true);
    let (child, registration) = owner.spawn("failed", generation, &mut command).unwrap();
    let mut unrelated = sleeper();
    let reaper = crate::instance_reaper::kill_and_reap(child, registration);
    tokio::time::timeout(Duration::from_secs(1), reaper)
        .await
        .unwrap()
        .unwrap();
    assert!(owner.wait_exit("failed", generation).await.unwrap());
    assert!(owner.wait("failed", generation).await.unwrap());
    assert!(!owner.is_live("failed", generation).unwrap());
    assert!(unrelated.try_wait().unwrap().is_none());
    unrelated.kill().await.unwrap();
}

#[tokio::test]
async fn live_generations_tracks_pending_exits_and_clears_before_full_retirement() {
    let retirements = Retirements::default();
    assert!(!retirements.has_live());
    assert!(retirements.live_generations().is_empty());

    let gen = Uuid::from_u128(0xabc1);
    let mut cmd = tokio::process::Command::new("sh");
    cmd.args(["-c", "sleep 30"]).kill_on_drop(true);
    let (mut child, mut reg) = retirements.spawn("vm-retire", gen, &mut cmd).unwrap();
    assert!(retirements.has_live());
    assert_eq!(retirements.live_generations(), vec![("vm-retire".into(), gen)]);

    let (tx, rx) = tokio::sync::oneshot::channel();
    let broker = tokio::spawn(async move {
        let _ = rx.await;
        crate::upstream_broker::BrokerCompletion {
            cleanup_confirmed: true,
            protocol_result: Ok(()),
        }
    });
    reg = reg.with_brokers([broker]);

    let wait_task = tokio::spawn(async move {
        let status = reg.wait_child(&mut child).await.unwrap();
        assert!(!status.success(), "killed child must not report a clean exit");
        reg.complete();
    });

    retirements.signal("vm-retire", gen, Signal::Kill).await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        retirements.wait_exit("vm-retire", gen),
    )
    .await
    .unwrap()
    .unwrap();

    // Native exit is confirmed while broker cleanup (full retirement) is still blocked.
    assert!(!retirements.has_live());
    assert!(retirements.live_generations().is_empty());
    assert!(!wait_task.is_finished());

    let _ = tx.send(());
    tokio::time::timeout(std::time::Duration::from_secs(5), wait_task)
        .await
        .unwrap()
        .unwrap();
    assert!(retirements.wait("vm-retire", gen).await.unwrap());
}

#[tokio::test]
async fn interrupted_exit_keeps_slot_and_blocks_restart_until_durable_receipt() {
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let session_dir = dir.path().join("session");
    let store_dir = dir.path().join("retirements");
    std::fs::create_dir_all(&session_dir).unwrap();
    let gen = Uuid::from_u128(0xabc2);
    let binding = capsem_core::managed_sessions::VmBinding::new("vm-lost".into(), gen).unwrap();
    capsem_core::session::spawn_owner::prepare(&session_dir, &binding, std::process::id()).unwrap();
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "managed_sessions::tests::recovery_native_child_fixture",
        "--nocapture",
    ])
    .env("CAPSEM_TEST_RECOVERY_ROOT", &session_dir)
    .env("CAPSEM_TEST_RECOVERY_BINDING", serde_json::to_string(&binding).unwrap())
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    let retirements = Retirements::default();
    let (mut child, reg) = retirements.spawn("vm-lost", gen, &mut cmd).unwrap();
    let stdin = child.stdin.take().unwrap();
    let child_pid = child.id().unwrap();
    // Wait until the child acquires SpawnOwner and records its own PID.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(session_dir.join("spawn-owner.json")).unwrap()).unwrap();
            if record["pid"].as_u64() == Some(u64::from(child_pid)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child never acquired SpawnOwner");
    let receipts = capsem_core::session::spawn_owner::RetirementStore::open(&store_dir).unwrap();

    // While observation is pending, a receipt cannot clear the slot.
    assert!(!retirements.confirm_exit_with_receipt(&binding, &receipts).unwrap());
    assert!(retirements.has_live());
    assert!(!retirements.has_interrupted());

    // Dropping the registration before exit confirmation publishes Interrupted
    // and must keep the generation counted as unconfirmed.
    drop(reg);
    assert!(retirements.wait_exit("vm-lost", gen).await.is_err());
    assert!(retirements.has_live());
    assert!(retirements.has_interrupted());
    assert_eq!(retirements.live_generations(), vec![("vm-lost".into(), gen)]);
    assert!(child.try_wait().unwrap().is_none());

    // A live child holding SpawnOwner cannot be fenced into a durable exit receipt.
    assert!(capsem_core::session::spawn_owner::fence(&session_dir, &binding).is_err());
    assert!(retirements.has_live());

    // Once the child actually exits and a durable receipt is retained,
    // recovery reclaims the slot while keeping wait_exit() reporting Interrupted.
    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success());
    let mut fence = capsem_core::session::spawn_owner::fence(&session_dir, &binding).unwrap();
    assert!(fence.confirm_exit().unwrap());
    receipts.retain(&fence).unwrap();
    assert!(retirements.confirm_exit_with_receipt(&binding, &receipts).unwrap());
    assert!(!retirements.has_live());
    assert!(!retirements.has_interrupted());
    assert!(retirements.live_generations().is_empty());
    assert!(retirements.wait_exit("vm-lost", gen).await.is_err());
}

#[tokio::test]
async fn confirmed_exit_releases_slot_even_if_full_retirement_is_interrupted() {
    let retirements = Retirements::default();
    let gen = Uuid::from_u128(0xabc3);
    let mut cmd = tokio::process::Command::new("sleep");
    cmd.arg("30").kill_on_drop(true);
    let (mut child, mut reg) = retirements.spawn("vm-post-exit", gen, &mut cmd).unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let broker = tokio::spawn(async move {
        let _ = rx.await;
        crate::upstream_broker::BrokerCompletion {
            cleanup_confirmed: false,
            protocol_result: Err("broker failed".into()),
        }
    });
    reg = reg.with_brokers([broker]);
    let task = tokio::spawn(async move {
        let err = reg.wait_child(&mut child).await.unwrap_err();
        assert!(err.to_string().contains("broker cleanup"));
        // Drop registration without calling complete().
    });
    retirements.signal("vm-post-exit", gen, Signal::Kill).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), retirements.wait_exit("vm-post-exit", gen))
        .await
        .unwrap()
        .unwrap();
    let _ = tx.send(());
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert!(retirements.wait("vm-post-exit", gen).await.is_err());
    assert!(!retirements.has_live());
    assert!(retirements.live_generations().is_empty());
}

#[tokio::test]
async fn spawn_failure_releases_slot_immediately_while_post_spawn_retirement_keeps_it() {
    let retirements = Retirements::default();
    let failed_gen = Uuid::from_u128(0xabc4);
    let mut missing = tokio::process::Command::new("/nonexistent/capsem-binary-for-test");
    assert!(retirements.spawn("no-child", failed_gen, &mut missing).is_err());
    assert!(retirements.wait_exit("no-child", failed_gen).await.unwrap());
    assert!(!retirements.has_live());
    assert!(retirements.live_generations().is_empty());

    let live_gen = Uuid::from_u128(0xabc5);
    let mut cmd = tokio::process::Command::new("sleep");
    cmd.arg("30").kill_on_drop(true);
    let (mut child, reg) = retirements.spawn("post-spawn", live_gen, &mut cmd).unwrap();
    assert!(retirements.has_live());
    assert_eq!(retirements.live_generations(), vec![("post-spawn".into(), live_gen)]);
    child.kill().await.unwrap();
    let _ = child.wait().await.unwrap();
    drop(reg);
    // Registration was dropped before wait_child observed exit -> slot remains held.
    assert!(retirements.has_live());
}

#[tokio::test]
async fn older_generation_exit_cannot_release_replacement_generation_slot() {
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let s1 = dir.path().join("s1");
    let store_dir = dir.path().join("retirements");
    std::fs::create_dir_all(&s1).unwrap();
    let g1 = Uuid::from_u128(0xabc6);
    let g2 = Uuid::from_u128(0xabc7);
    let b1 = capsem_core::managed_sessions::VmBinding::new("same-vm".into(), g1).unwrap();
    capsem_core::session::spawn_owner::prepare(&s1, &b1, std::process::id()).unwrap();
    let retirements = Retirements::default();
    let mut cmd1 = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd1.args([
        "--exact",
        "managed_sessions::tests::recovery_native_child_fixture",
        "--nocapture",
    ])
    .env("CAPSEM_TEST_RECOVERY_ROOT", &s1)
    .env("CAPSEM_TEST_RECOVERY_BINDING", serde_json::to_string(&b1).unwrap())
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    let (mut c1, reg1) = retirements.spawn("same-vm", g1, &mut cmd1).unwrap();
    let stdin1 = c1.stdin.take().unwrap();
    let c1_pid = c1.id().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(s1.join("spawn-owner.json")).unwrap()).unwrap();
            if record["pid"].as_u64() == Some(u64::from(c1_pid)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("c1 never acquired SpawnOwner");
    let mut cmd2 = tokio::process::Command::new("sleep");
    cmd2.arg("30").kill_on_drop(true);
    let (mut c2, reg2) = retirements.spawn("same-vm", g2, &mut cmd2).unwrap();

    drop(reg1);
    drop(reg2);
    drop(stdin1);
    let _ = tokio::time::timeout(Duration::from_secs(5), c1.wait())
        .await
        .unwrap()
        .unwrap();
    let mut fence1 = capsem_core::session::spawn_owner::fence(&s1, &b1).unwrap();
    assert!(fence1.confirm_exit().unwrap());
    let receipts = capsem_core::session::spawn_owner::RetirementStore::open(&store_dir).unwrap();
    receipts.retain(&fence1).unwrap();

    assert!(retirements.confirm_exit_with_receipt(&b1, &receipts).unwrap());
    let remaining = retirements.live_generations();
    assert_eq!(remaining, vec![("same-vm".into(), g2)]);
    assert!(retirements.has_live());
    c2.kill().await.unwrap();
    let _ = c2.wait().await.unwrap();
}

#[tokio::test]
async fn receipt_obtained_while_pending_reclaims_slot_only_after_interrupted_transition() {
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let session_dir = dir.path().join("session");
    let store_dir = dir.path().join("retirements");
    std::fs::create_dir_all(&session_dir).unwrap();
    let gen = Uuid::from_u128(0xabc8);
    let binding = capsem_core::managed_sessions::VmBinding::new("vm-pending-receipt".into(), gen).unwrap();
    capsem_core::session::spawn_owner::prepare(&session_dir, &binding, std::process::id()).unwrap();
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "managed_sessions::tests::recovery_native_child_fixture",
        "--nocapture",
    ])
    .env("CAPSEM_TEST_RECOVERY_ROOT", &session_dir)
    .env("CAPSEM_TEST_RECOVERY_BINDING", serde_json::to_string(&binding).unwrap())
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    let retirements = Retirements::default();
    let (mut child, reg) = retirements.spawn("vm-pending-receipt", gen, &mut cmd).unwrap();
    let stdin = child.stdin.take().unwrap();
    let child_pid = child.id().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(session_dir.join("spawn-owner.json")).unwrap()).unwrap();
            if record["pid"].as_u64() == Some(u64::from(child_pid)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child never acquired SpawnOwner");
    drop(stdin);
    assert!(tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
    let receipts = capsem_core::session::spawn_owner::RetirementStore::open(&store_dir).unwrap();
    let mut fence = capsem_core::session::spawn_owner::fence(&session_dir, &binding).unwrap();

    // Receipt retained while observation is still Pending must NOT free the slot yet.
    assert!(!retirements
        .confirm_fenced_exit(&binding, &mut fence, &receipts)
        .unwrap());
    assert!(retirements.has_live());
    assert_eq!(retirements.live_generations(), vec![("vm-pending-receipt".into(), gen)]);

    // Dropping the registration publishes Interrupted and immediately consumes
    // the remembered durable proof without any extra disk read.
    drop(reg);
    assert!(!retirements.has_live());
    assert!(retirements.live_generations().is_empty());
    assert!(retirements.wait_exit("vm-pending-receipt", gen).await.is_err());
    assert!(retirements.wait("vm-pending-receipt", gen).await.is_err());
}

#[tokio::test]
async fn persist_native_exit_reconciles_interrupted_slot_without_second_store_lock() {
    use capsem_foundation::unix::lock::{self, LockAttempt, LockMode};
    use std::process::Stdio;
    let state = crate::tests::make_test_state();
    let session_dir = state.run_dir.join("sessions/vm-busy-proof");
    std::fs::create_dir_all(&session_dir).unwrap();
    let gen = Uuid::from_u128(0xabc9);
    let binding = capsem_core::managed_sessions::VmBinding::new("vm-busy-proof".into(), gen).unwrap();
    capsem_core::session::spawn_owner::prepare(&session_dir, &binding, std::process::id()).unwrap();
    let mut cmd = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "managed_sessions::tests::recovery_native_child_fixture",
        "--nocapture",
    ])
    .env("CAPSEM_TEST_RECOVERY_ROOT", &session_dir)
    .env("CAPSEM_TEST_RECOVERY_BINDING", serde_json::to_string(&binding).unwrap())
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    let (mut child, reg) = state.retirements.spawn("vm-busy-proof", gen, &mut cmd).unwrap();
    let stdin = child.stdin.take().unwrap();
    let child_pid = child.id().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(session_dir.join("spawn-owner.json")).unwrap()).unwrap();
            if record["pid"].as_u64() == Some(u64::from(child_pid)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child never acquired SpawnOwner");
    drop(reg);
    drop(stdin);
    assert!(tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());

    // Another holder takes the store lock right after `retain()`. The slot must
    // still be freed: the proof is applied without reading the store again.
    let lock_path = state.native_retirements_path().join("retirements.lock");
    let (attempt, held) = std::sync::mpsc::channel();
    *state.retirements.after_retain.lock().unwrap() = Some(Box::new(move || {
        attempt
            .send(lock::try_acquire(&lock_path, LockMode::Exclusive).unwrap())
            .unwrap();
    }));
    let receipts = capsem_core::session::spawn_owner::RetirementStore::open(&state.native_retirements_path()).unwrap();
    let mut fence = capsem_core::session::spawn_owner::fence(&session_dir, &binding).unwrap();
    assert!(state
        .retirements
        .confirm_fenced_exit(&binding, &mut fence, &receipts)
        .unwrap());
    let LockAttempt::Acquired(held_lock) = held.try_recv().unwrap() else {
        panic!("store lock must be free right after retain()");
    };
    assert!(receipts.contains(&binding).is_err(), "the store must still be busy");
    assert!(!state.retirements.has_live());
    assert!(state.retirements.wait_exit("vm-busy-proof", gen).await.is_err());

    // Error propagation when the store lock is contended before retain():
    // persist_spawn_identity must fail WITHOUT overwriting spawn-owner.json or freeing capacity.
    let gen2 = Uuid::from_u128(0xabca);
    let binding2 = capsem_core::managed_sessions::VmBinding::new("vm-busy-replace".into(), gen2).unwrap();
    let dir2 = state.run_dir.join("sessions/vm-busy-replace");
    std::fs::create_dir_all(&dir2).unwrap();
    capsem_core::session::spawn_owner::prepare(&dir2, &binding2, std::process::id()).unwrap();
    let mut cmd2 = tokio::process::Command::new("sh");
    cmd2.args(["-c", "exit 0"]);
    let (mut c2, reg2) = state.retirements.spawn("vm-busy-replace", gen2, &mut cmd2).unwrap();
    let _ = c2.wait().await;
    drop(reg2);
    let gen3 = Uuid::from_u128(0xabcb);
    assert!(state.persist_spawn_identity(&dir2, "vm-busy-replace", gen3).is_err());
    let session_root = capsem_foundation::unix::contained::ContainedDir::open_root(&dir2).unwrap();
    assert_eq!(
        capsem_core::session::read_spawn_identity(&session_root).unwrap(),
        Some(binding2.clone())
    );
    assert!(state.retirements.has_live());
    drop(held_lock);
    state.persist_spawn_identity(&dir2, "vm-busy-replace", gen3).unwrap();
    assert!(receipts.contains(&binding2).unwrap());
    assert!(!state.retirements.has_live());
}

/// A confirmed exit holds no slot, so replacing that generation must not
/// depend on the store lock another VM's cleanup may be holding.
#[tokio::test]
async fn persist_spawn_identity_replaces_a_confirmed_generation_while_the_store_is_busy() {
    use capsem_core::session::spawn_owner::RetirementStore;
    use capsem_foundation::unix::lock::{self, LockAttempt, LockMode};
    let state = crate::tests::make_test_state();
    let session_dir = state.run_dir.join("sessions/vm-confirmed");
    std::fs::create_dir_all(&session_dir).unwrap();
    let g1 = Uuid::from_u128(0xabd0);
    let g2 = Uuid::from_u128(0xabd1);
    state.persist_spawn_identity(&session_dir, "vm-confirmed", g1).unwrap();
    let mut cmd = tokio::process::Command::new("true");
    let (mut child, registration) = state.retirements.spawn("vm-confirmed", g1, &mut cmd).unwrap();
    child.wait().await.unwrap();
    registration.publish_exit(Outcome::Complete);
    registration.complete();
    assert!(!state.retirements.has_live());

    let store_path = state.native_retirements_path();
    RetirementStore::open(&store_path).unwrap();
    let LockAttempt::Acquired(_held) =
        lock::try_acquire(&store_path.join("retirements.lock"), LockMode::Exclusive).unwrap()
    else {
        panic!("store lock must be free");
    };
    state.persist_spawn_identity(&session_dir, "vm-confirmed", g2).unwrap();
    let root = capsem_foundation::unix::contained::ContainedDir::open_root(&session_dir).unwrap();
    let current = capsem_core::session::read_spawn_identity(&root).unwrap().unwrap();
    assert_eq!(current.generation(), g2);
}

#[tokio::test]
async fn persist_spawn_identity_reconciles_exited_previous_generation_and_preserves_live_one() {
    use std::process::Stdio;
    let state = crate::tests::make_test_state();
    let session_dir = state.run_dir.join("sessions/vm-replace-gen");
    std::fs::create_dir_all(&session_dir).unwrap();
    let g1 = Uuid::from_u128(0xabcc);
    let g2 = Uuid::from_u128(0xabcd);
    let b1 = capsem_core::managed_sessions::VmBinding::new("vm-replace-gen".into(), g1).unwrap();
    state
        .persist_spawn_identity(&session_dir, "vm-replace-gen", g1)
        .unwrap();
    let mut cmd1 = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd1.args([
        "--exact",
        "managed_sessions::tests::recovery_native_child_fixture",
        "--nocapture",
    ])
    .env("CAPSEM_TEST_RECOVERY_ROOT", &session_dir)
    .env("CAPSEM_TEST_RECOVERY_BINDING", serde_json::to_string(&b1).unwrap())
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    let (mut c1, reg1) = state.retirements.spawn("vm-replace-gen", g1, &mut cmd1).unwrap();
    let stdin1 = c1.stdin.take().unwrap();
    let c1_pid = c1.id().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(session_dir.join("spawn-owner.json")).unwrap()).unwrap();
            if record["pid"].as_u64() == Some(u64::from(c1_pid)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("c1 never acquired SpawnOwner");
    drop(reg1);

    // While g1 is still live, replacement MUST fail and keep spawn-owner.json and capacity intact.
    assert!(state
        .persist_spawn_identity(&session_dir, "vm-replace-gen", g2)
        .is_err());
    let root = capsem_foundation::unix::contained::ContainedDir::open_root(&session_dir).unwrap();
    assert_eq!(
        capsem_core::session::read_spawn_identity(&root).unwrap(),
        Some(b1.clone())
    );
    assert_eq!(
        state.retirements.live_generations(),
        vec![("vm-replace-gen".into(), g1)]
    );

    // Once g1 exits, replacing with g2 retains g1's durable receipt and frees g1 immediately.
    drop(stdin1);
    assert!(tokio::time::timeout(Duration::from_secs(5), c1.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
    state
        .persist_spawn_identity(&session_dir, "vm-replace-gen", g2)
        .unwrap();
    let receipts = capsem_core::session::spawn_owner::RetirementStore::open(&state.native_retirements_path()).unwrap();
    assert!(receipts.contains(&b1).unwrap());
    assert!(!state.retirements.has_live());
    assert!(state.retirements.wait_exit("vm-replace-gen", g1).await.is_err());

    // Confirming g1 again is idempotent and never releases an active g2.
    let mut cmd2 = tokio::process::Command::new("sleep");
    cmd2.arg("30").kill_on_drop(true);
    let (mut c2, _reg2) = state.retirements.spawn("vm-replace-gen", g2, &mut cmd2).unwrap();
    assert!(state.retirements.check_and_confirm_receipt(&b1, &receipts).unwrap());
    assert!(!state.retirements.confirm_exit_with_receipt(&b1, &receipts).unwrap());
    assert_eq!(
        state.retirements.live_generations(),
        vec![("vm-replace-gen".into(), g2)]
    );
    c2.kill().await.unwrap();
    let _ = c2.wait().await;
}

#[tokio::test]
async fn concurrent_receipt_confirmations_are_idempotent_and_isolated() {
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let s1 = dir.path().join("s1");
    let store_dir = dir.path().join("retirements");
    std::fs::create_dir_all(&s1).unwrap();
    let g1 = Uuid::from_u128(0xabce);
    let g2 = Uuid::from_u128(0xabcf);
    let b1 = capsem_core::managed_sessions::VmBinding::new("vm-concurrent".into(), g1).unwrap();
    capsem_core::session::spawn_owner::prepare(&s1, &b1, std::process::id()).unwrap();
    let retirements = std::sync::Arc::new(Retirements::default());
    let mut cmd1 = tokio::process::Command::new(std::env::current_exe().unwrap());
    cmd1.args([
        "--exact",
        "managed_sessions::tests::recovery_native_child_fixture",
        "--nocapture",
    ])
    .env("CAPSEM_TEST_RECOVERY_ROOT", &s1)
    .env("CAPSEM_TEST_RECOVERY_BINDING", serde_json::to_string(&b1).unwrap())
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    let (mut c1, reg1) = retirements.spawn("vm-concurrent", g1, &mut cmd1).unwrap();
    let stdin1 = c1.stdin.take().unwrap();
    let c1_pid = c1.id().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(s1.join("spawn-owner.json")).unwrap()).unwrap();
            if record["pid"].as_u64() == Some(u64::from(c1_pid)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("c1 never acquired SpawnOwner");
    let mut cmd2 = tokio::process::Command::new("sleep");
    cmd2.arg("30").kill_on_drop(true);
    let (mut c2, _reg2) = retirements.spawn("vm-concurrent", g2, &mut cmd2).unwrap();
    drop(reg1);
    drop(stdin1);
    assert!(tokio::time::timeout(Duration::from_secs(5), c1.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
    let mut fence1 = capsem_core::session::spawn_owner::fence(&s1, &b1).unwrap();
    let receipts = capsem_core::session::spawn_owner::RetirementStore::open(&store_dir).unwrap();
    assert!(fence1.confirm_exit().unwrap());
    receipts.retain(&fence1).unwrap();

    let mut tasks = Vec::new();
    for _ in 0..8 {
        let ret = std::sync::Arc::clone(&retirements);
        let b = b1.clone();
        let sd = store_dir.clone();
        tasks.push(tokio::task::spawn_blocking(move || {
            let store = capsem_core::session::spawn_owner::RetirementStore::open(&sd).unwrap();
            ret.confirm_exit_with_receipt(&b, &store)
        }));
    }
    let mut freed = 0usize;
    for t in tasks {
        match t.await.unwrap() {
            Ok(true) => freed += 1,
            Ok(false) => {}
            Err(e) => assert!(
                e.to_string().contains("native retirement store is busy"),
                "unexpected error: {e}"
            ),
        }
    }
    assert!(freed <= 1, "at most one caller may observe the transition, got {freed}");
    if freed == 0 {
        let store = capsem_core::session::spawn_owner::RetirementStore::open(&store_dir).unwrap();
        assert!(retirements.confirm_exit_with_receipt(&b1, &store).unwrap());
    }
    assert_eq!(retirements.live_generations(), vec![("vm-concurrent".into(), g2)]);
    c2.kill().await.unwrap();
    let _ = c2.wait().await;
}

/// Suspend answers once the VM has exited, while the reaper is still recording
/// that exit. A resume sent right then waits for the record.
#[tokio::test]
async fn a_new_spawn_waits_while_the_last_exit_is_being_recorded() {
    let state = crate::tests::make_test_state();
    let session_dir = state.run_dir.join("sessions/vm-resumed");
    std::fs::create_dir_all(&session_dir).unwrap();
    let first = Uuid::from_u128(0xabe0);
    state.persist_spawn_identity(&session_dir, "vm-resumed", first).unwrap();
    let (mut child, registration) = state
        .retirements
        .spawn("vm-resumed", first, &mut tokio::process::Command::new("true"))
        .unwrap();
    assert!(child.wait().await.unwrap().success());
    drop(registration);

    let (started, resume) = std::sync::mpsc::channel();
    let resume_state = Arc::clone(&state);
    let resume_dir = session_dir.clone();
    *state.retirements.after_retain.lock().unwrap() = Some(Box::new(move || {
        let (running, ready) = std::sync::mpsc::channel();
        let spawn = std::thread::spawn(move || {
            running.send(()).unwrap();
            resume_state.persist_spawn_identity(&resume_dir, "vm-resumed", Uuid::from_u128(0xabe1))
        });
        ready.recv().unwrap();
        // Room for a spawn that does not wait to be refused; one that waits
        // passes however the threads are scheduled.
        for _ in 0..100_000 {
            if spawn.is_finished() {
                break;
            }
            std::thread::yield_now();
        }
        started.send(spawn).unwrap();
    }));
    let binding = capsem_core::managed_sessions::VmBinding::new("vm-resumed".into(), first).unwrap();
    state.persist_native_exit(&session_dir, &binding, false).unwrap();

    resume.recv().unwrap().join().unwrap().unwrap();
}
