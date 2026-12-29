use super::*;

/// Stopped VMs whose `capsem-process` is a script: it records its spawn, then
/// reports ready once the test releases that VM, or exits when told to fail.
pub(super) struct Starts {
    pub(super) state: Arc<ServiceState>,
    dir: tempfile::TempDir,
    _settings: tempfile::TempDir,
    _env: Box<dyn std::any::Any>,
}

impl Starts {
    /// The caller holds `SETTINGS_ENV_LOCK` for the whole test.
    pub(super) fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        // A start hands every credential held in memory to its VM's process.
        capsem_credentials::CredentialStore::global().clear_for_test();
        let settings = tempfile::tempdir().unwrap();
        let env = crate::tests::install_empty_settings_env(&settings);
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-capsem-process");
        let root = dir.path().display();
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nwhile [ \"$#\" -gt 0 ]; do\n  case $1 in --uds-path) sock=$2;; --id) id=$2;; esac\n  shift\ndone\n\
                 echo spawned >> \"{root}/$id.spawns\"\n\
                 while [ ! -e \"{root}/$id.release\" ] && [ ! -e \"{root}/auto-ready\" ]; do\n  [ -e \"{root}/$id.fail\" ] && exit 3\n  [ -d \"{root}\" ] || exit 4\n  sleep 0.01\ndone\n\
                 printf ready > \"${{sock%.sock}}.ready\"\nwhile [ -d \"{root}\" ]; do sleep 0.05; done\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut state = crate::tests::test_state(dir.path().join("run"), dir.path().join("assets"), None);
        state.process_binary = script;
        crate::tests::install_test_ledger_worker(&mut state, dir.path());
        let state = Arc::new(state);
        crate::tests::install_test_runtime_assets(&state);
        Self {
            state,
            dir,
            _settings: settings,
            _env: Box::new(env),
        }
    }

    pub(super) fn stopped_vm(&self, name: &str) -> String {
        let mut entry = test_persistent_entry(name, PathBuf::new());
        entry.session_dir = self.state.run_dir.join("persistent").join(&entry.id);
        entry.asset_pins = self.state.runtime_asset_set().unwrap().pins;
        std::fs::create_dir_all(entry.session_dir.join("system")).unwrap();
        std::fs::create_dir_all(entry.session_dir.join("guest/workspace")).unwrap();
        let overlay = std::fs::File::create(entry.session_dir.join("system/rootfs.img")).unwrap();
        overlay.set_len(1 << 30).unwrap();
        std::fs::write(
            entry.session_dir.join("guest/workspace/notes.txt"),
            format!("from-{name}"),
        )
        .unwrap();
        let id = entry.id.clone();
        self.state.persistent_registry.lock().unwrap().register(entry).unwrap();
        id
    }

    pub(super) fn start(&self, id: &str) -> tokio::task::JoinHandle<Result<(), AppError>> {
        let state = Arc::clone(&self.state);
        let id = id.to_owned();
        tokio::spawn(async move {
            handle_resume(
                crate::tests::operator_actor(),
                State(state),
                Path(id),
                axum::body::Bytes::new(),
            )
            .await
            .map(|_| ())
        })
    }

    pub(super) fn tell(&self, id: &str, order: &str) {
        std::fs::write(self.dir.path().join(format!("{id}.{order}")), "").unwrap();
    }

    pub(super) fn spawns(&self, id: &str) -> usize {
        std::fs::read_to_string(self.dir.path().join(format!("{id}.spawns")))
            .map(|lines| lines.lines().count())
            .unwrap_or(0)
    }

    pub(super) async fn until_spawned(&self, id: &str, start: &mut tokio::task::JoinHandle<Result<(), AppError>>) {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while self.spawns(id) == 0 {
                assert!(!start.is_finished(), "start finished without spawning: {start:?}");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the VM's process was never spawned");
    }

    pub(super) async fn finish(self, ids: &[&str]) {
        for id in ids {
            let _ = shutdown_vm_process(&self.state, id, ShutdownMode::Discard, None).await;
        }
    }
}

pub(super) async fn settled(task: tokio::task::JoinHandle<Result<(), AppError>>) -> Result<(), AppError> {
    tokio::time::timeout(std::time::Duration::from_secs(10), task)
        .await
        .expect("start did not settle")
        .unwrap()
}

/// Neither test fixture process can report ready until both have started, so
/// this fails when one start holds the service-wide lock until ready.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starts_of_different_vms_overlap() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let (a, b) = (starts.stopped_vm("a"), starts.stopped_vm("b"));

    let mut sa = starts.start(&a);
    starts.until_spawned(&a, &mut sa).await;
    let mut sb = starts.start(&b);
    starts.until_spawned(&b, &mut sb).await;

    starts.tell(&a, "release");
    starts.tell(&b, "release");
    settled(sa).await.unwrap();
    settled(sb).await.unwrap();
    assert_eq!(starts.spawns(&a), 1);
    assert_eq!(starts.spawns(&b), 1);
    starts.finish(&[&a, &b]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_starts_of_one_vm_spawn_it_once() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let id = starts.stopped_vm("same");

    let mut first = starts.start(&id);
    starts.until_spawned(&id, &mut first).await;
    let second = starts.start(&id);
    // Let the second task enter the runtime and observe it stays blocked while
    // the first start holds the lifecycle lock.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(!second.is_finished());
    assert_eq!(starts.spawns(&id), 1);
    starts.tell(&id, "release");

    settled(first).await.unwrap();
    settled(second).await.unwrap();
    assert_eq!(starts.spawns(&id), 1);
    starts.finish(&[&id]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_start_is_reported_and_releases_its_locks() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    let (id, peer) = (starts.stopped_vm("flaky"), starts.stopped_vm("after-failure"));

    let mut failed = starts.start(&id);
    starts.until_spawned(&id, &mut failed).await;
    starts.tell(&id, "fail");
    let err = settled(failed)
        .await
        .expect_err("failed fixture process must fail start");
    assert!(
        err.body.error.contains("exited before signalling ready"),
        "unexpected error: {err:?}"
    );
    assert_eq!(starts.spawns(&id), 1);

    let released = async {
        drop(starts.state.lifecycle.vz.write().await);
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), released)
        .await
        .expect("a failed start kept the lifecycle lock");
    assert!(!starts.state.instances.lock().unwrap().contains_key(&id));

    let mut next = starts.start(&peer);
    starts.until_spawned(&peer, &mut next).await;
    starts.tell(&peer, "release");
    settled(next).await.unwrap();
    assert_eq!(starts.spawns(&peer), 1);
    starts.finish(&[&peer]).await;
}

/// Fill `10 - remaining` of the default 10 `max_concurrent_vms` places through
/// the reservation path (upstream `ui-metadata.generated.json` does not yet
/// expose `vm.resources.max_concurrent_vms` to `settings.toml` overrides).
fn occupy_launch_slots(state: &ServiceState, remaining: usize) -> Vec<capsem_service::lifecycle::LaunchSlot<'_>> {
    let default_limit = capsem_core::net::policy_config::load_merged_vm_settings()
        .max_concurrent_vms
        .unwrap_or(10) as usize;
    assert_eq!(default_limit, 10);
    (0..(default_limit - remaining))
        .map(|index| state.reserve_launch_slot(&format!("occupied-{index}"), None).unwrap())
        .collect()
}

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
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while starts.state.instances.lock().unwrap().contains_key(&vm_a) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("VM A was never evicted");
    assert!(!stop_task.is_finished());
    assert!(starts.state.retirements.is_live(&vm_a, gen_a).unwrap());

    // Even though A is gone from `instances`, its live native process still occupies the sole slot.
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

    // Slot is reclaimed once A's native exit is confirmed.
    let vm_b = starts.stopped_vm("cap-evicted-b-resume");
    let mut start_b = starts.start(&vm_b);
    starts.until_spawned(&vm_b, &mut start_b).await;
    starts.tell(&vm_b, "release");
    settled(start_b).await.unwrap();
    drop(occupied);
    starts.finish(&[&vm_b]).await;
}
