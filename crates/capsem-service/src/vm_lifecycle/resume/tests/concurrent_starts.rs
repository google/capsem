use super::*;

mod capacity;
#[cfg(not(target_os = "macos"))]
mod clones_and_forks;
#[cfg(not(target_os = "macos"))]
mod housekeeping;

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

    pub(super) async fn until_registered(&self, id: &str, start: &mut tokio::task::JoinHandle<Result<(), AppError>>) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !self.state.instances.lock().unwrap().contains_key(id) {
                assert!(!start.is_finished(), "start finished without registering {id}");
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the VM was never registered");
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

#[cfg(not(target_os = "macos"))]
pub(super) async fn until_lock_contended(
    state: &ServiceState,
    id: &str,
    task: &tokio::task::JoinHandle<impl std::fmt::Debug>,
) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.lifecycle.vm_lock_strong_count(id) < 2 {
            assert!(!task.is_finished(), "operation finished before contending on {id}");
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("operation never reached the VM lock");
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
    #[cfg(not(target_os = "macos"))]
    until_lock_contended(&starts.state, &id, &second).await;
    #[cfg(target_os = "macos")]
    {
        assert!(starts.state.lifecycle.vz.try_read().is_err());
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
        drop(starts.state.lifecycle.start(&id).await);
        drop(starts.state.lifecycle.vz.write().await);
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), released)
        .await
        .expect("a failed start kept a lock");
    assert!(!starts.state.instances.lock().unwrap().contains_key(&id));

    let mut next = starts.start(&peer);
    starts.until_spawned(&peer, &mut next).await;
    starts.tell(&peer, "release");
    settled(next).await.unwrap();
    assert_eq!(starts.spawns(&peer), 1);
    starts.finish(&[&peer]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_and_delete_wait_for_the_start_of_their_vm() {
    let _env_lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let starts = Starts::new();
    for deleting in [false, true] {
        let label = if deleting { "delete-waits" } else { "stop-waits" };
        let id = starts.stopped_vm(label);
        let mut start = starts.start(&id);
        starts.until_spawned(&id, &mut start).await;

        let state = Arc::clone(&starts.state);
        let target = id.clone();
        let teardown = tokio::spawn(async move {
            if deleting {
                handle_delete(crate::tests::operator_actor(), State(state), Path(target))
                    .await
                    .map(|_| ())
            } else {
                handle_stop(crate::tests::operator_actor(), State(state), Path(target))
                    .await
                    .map(|_| ())
            }
        });
        #[cfg(not(target_os = "macos"))]
        until_lock_contended(&starts.state, &id, &teardown).await;
        #[cfg(target_os = "macos")]
        {
            assert!(starts.state.lifecycle.vz.try_read().is_err());
            tokio::task::yield_now().await;
        }
        starts.until_registered(&id, &mut start).await;
        assert!(!teardown.is_finished(), "teardown overlapped the start of its VM");
        starts.tell(&id, "release");
        settled(start).await.unwrap();
        settled(teardown).await.unwrap();
    }
    starts.finish(&[]).await;
}
