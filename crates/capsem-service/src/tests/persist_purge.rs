use super::*;

fn insert_ephemeral_instance(state: &ServiceState, id: &str) -> PathBuf {
    let session_dir = state.run_dir.join("sessions").join(id);
    std::fs::create_dir_all(&session_dir).unwrap();
    std::fs::write(session_dir.join("marker"), id.as_bytes()).unwrap();
    insert_fake_instance_with_session_dir(state, id, std::process::id(), session_dir.clone());
    session_dir
}

async fn persist(state: &Arc<ServiceState>, id: &str, name: &str) -> Result<Json<PersistResponse>, AppError> {
    handle_persist(
        crate::tests::operator_actor(),
        State(Arc::clone(state)),
        Path(id.to_string()),
        Json(PersistRequest { name: name.to_string() }),
    )
    .await
}

#[tokio::test]
async fn managed_spawn_cannot_transfer_to_persistence_through_ordinary_save_route() {
    use capsem_core::managed_sessions::{Capability, LeaseClock, LeasePolicy, Registry, Reservation, VmBinding};
    let (state, _dir) = make_test_state_with_tempdir();
    let id = new_persistent_vm_id();
    let session = insert_ephemeral_instance(&state, &id);
    let generation = state.instances.lock().unwrap().get(&id).unwrap().generation;
    let store = Registry::open(&state.run_dir.join("managed-ownership")).unwrap();
    let cap = Capability::from_bytes([84; 32]);
    let Reservation::New(ticket) = store.reserve(capsem_crypto::uuid_v4(), &cap).unwrap() else {
        panic!();
    };
    let now = LeaseClock::new(100, std::time::Instant::now());
    store
        .start_lease(
            &ticket,
            LeasePolicy::new(std::time::Duration::from_secs(300)).unwrap(),
            now,
        )
        .unwrap();
    store.begin_create(&ticket, now).unwrap();
    store
        .prepare_spawn(&ticket, VmBinding::new(id.clone(), generation).unwrap(), now)
        .unwrap();
    let result = persist(&state, &id, "escape-ownership").await;
    let error = match result {
        Err(error) => error,
        Ok(_) => panic!("managed VM escaped to persistence"),
    };
    assert_eq!(error.status, StatusCode::CONFLICT);
    assert_still_ephemeral(&state, &id, &session);
    assert!(registry_entry_dir(&state, "escape-ownership").is_none());
}

#[tokio::test]
async fn unreadable_ownership_cannot_authorize_persistence_of_an_unclassified_spawn() {
    let (state, _dir) = make_test_state_with_tempdir();
    let id = new_persistent_vm_id();
    let session = insert_ephemeral_instance(&state, &id);
    let request = capsem_crypto::uuid_v4();
    std::fs::write(
        state.run_dir.join("managed-ownership").join(format!("{request}.json")),
        b"corrupt private metadata",
    )
    .unwrap();
    let result = persist(&state, &id, "unclassified").await;
    let error = match result {
        Err(error) => error,
        Ok(_) => panic!("corrupt ownership authorized persistence"),
    };
    assert_eq!(error.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!error.body.error.contains("private"));
    assert_still_ephemeral(&state, &id, &session);
    assert!(registry_entry_dir(&state, "unclassified").is_none());
}

fn assert_still_ephemeral(state: &ServiceState, id: &str, session_dir: &StdPath) {
    assert!(
        session_dir.join("marker").is_file(),
        "loser's session dir must stay where its process is running: {}",
        session_dir.display()
    );
    assert!(
        !state.run_dir.join("persistent").join(id).exists(),
        "loser must not leave an orphaned persistent/{id} directory"
    );
    let (persistent, live_dir) = state
        .instances
        .lock()
        .unwrap()
        .get(id)
        .map(|info| (info.persistent, info.session_dir.clone()))
        .expect("loser instance still registered");
    assert!(!persistent, "loser must still be reported as ephemeral");
    assert_eq!(
        live_dir, session_dir,
        "loser's InstanceInfo must still point at its live dir"
    );
}

fn registry_entry_dir(state: &ServiceState, name: &str) -> Option<PathBuf> {
    state
        .persistent_registry
        .lock()
        .unwrap()
        .get(name)
        .map(|entry| entry.session_dir.clone())
}

/// A running capsem-process holds its session directory by path: the
/// VirtioFS workspace and every lazily opened session.db reader name
/// `sessions/<id>/...`. Renaming that directory under a live process left
/// them failing until the next restart. Persist now claims the name
/// and registers the directory where it is; the move to `persistent/<id>`
/// happens when the process has exited.
#[tokio::test]
async fn persist_keeps_the_live_session_dir_while_the_process_runs() {
    let (state, _dir) = make_test_state_with_tempdir();
    install_test_runtime_assets(&state);
    let session_dir = insert_ephemeral_instance(&state, "live-src");

    let _ = persist(&state, "live-src", "kept").await.expect("persist succeeds");

    assert!(session_dir.join("marker").is_file(), "the live dir must not move");
    assert!(
        !state.run_dir.join("persistent").join("live-src").exists(),
        "nothing may be renamed under persistent/ while the process runs"
    );
    assert_eq!(
        registry_entry_dir(&state, "kept").as_deref(),
        Some(session_dir.as_path())
    );
    let (persistent, name, live_dir) = state
        .instances
        .lock()
        .unwrap()
        .get("live-src")
        .map(|info| (info.persistent, info.name.clone(), info.session_dir.clone()))
        .expect("instance still registered");
    assert!(persistent);
    assert_eq!(name, "kept");
    assert_eq!(live_dir, session_dir);
}

#[tokio::test]
async fn persist_refuses_a_duplicate_id_and_leaves_the_instance_ephemeral() {
    // `register` refuses a duplicate id as well as a duplicate name. The
    // refusal must leave no trace: no entry, no moved directory, and an
    // InstanceInfo that still says ephemeral.
    let (state, _dir) = make_test_state_with_tempdir();
    install_test_runtime_assets(&state);
    let session_dir = insert_ephemeral_instance(&state, "persist-src");
    let mut clash = test_persistent_entry("other-name", state.run_dir.join("persistent").join("elsewhere"));
    clash.id = "persist-src".to_string();
    state.persistent_registry.lock().unwrap().register(clash).unwrap();

    let error = persist(&state, "persist-src", "fresh-name")
        .await
        .expect_err("duplicate id must be refused");
    assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", error.body.error);

    assert_still_ephemeral(&state, "persist-src", &session_dir);
    let (claimed, entries) = {
        let registry = state.persistent_registry.lock().unwrap();
        (registry.contains("fresh-name"), registry.list().count())
    };
    assert!(!claimed);
    assert_eq!(entries, 1, "only the pre-existing entry remains");
}

#[tokio::test]
async fn racing_persists_on_one_name_leave_one_entry_and_no_orphan() {
    // Every handler runs synchronously up to the claim, which it hands to the
    // blocking pool; joining them on one runtime thread therefore races the
    // four claims themselves, each on its own thread against one registry.
    let (state, _dir) = make_test_state_with_tempdir();
    install_test_runtime_assets(&state);
    let ids = ["race-a", "race-b", "race-c", "race-d"];
    let dirs: Vec<PathBuf> = ids.iter().map(|id| insert_ephemeral_instance(&state, id)).collect();

    let outcomes = futures::future::join_all(ids.iter().map(|id| persist(&state, id, "shared"))).await;
    let mut winners = Vec::new();
    let mut losers = Vec::new();
    for (id, outcome) in ids.iter().zip(outcomes) {
        let id = id.to_string();
        match outcome {
            Ok(_) => winners.push(id),
            Err(error) => {
                assert_eq!(
                    error.status,
                    StatusCode::CONFLICT,
                    "loser must see a name conflict: {}",
                    error.body.error
                );
                losers.push(id);
            }
        }
    }
    assert_eq!(
        winners.len(),
        1,
        "exactly one persist may win the name: {winners:?} / {losers:?}"
    );
    assert_eq!(losers.len(), 3);

    let winner = &winners[0];
    let (entries, entry_id, entry_dir) = {
        let registry = state.persistent_registry.lock().unwrap();
        let entry = registry.get("shared").expect("winner registered under the shared name");
        (registry.list().count(), entry.id.clone(), entry.session_dir.clone())
    };
    assert_eq!(entries, 1);
    assert_eq!(&entry_id, winner);
    assert_eq!(entry_dir, state.run_dir.join("sessions").join(winner));
    assert!(entry_dir.join("marker").is_file());
    let (persistent, name) = state
        .instances
        .lock()
        .unwrap()
        .get(winner)
        .map(|info| (info.persistent, info.name.clone()))
        .unwrap();
    assert!(persistent);
    assert_eq!(name, "shared");
    for (id, session_dir) in ids.iter().zip(dirs) {
        if id != winner {
            assert_still_ephemeral(&state, id, &session_dir);
        }
    }
}

/// Register `name` as a persisted session still living where it ran, with a
/// fake running instance, and reap a child that exits with `code`.
async fn reap_persisted_live_session(state: &Arc<ServiceState>, id: &str, name: &str, code: i32) -> PathBuf {
    let live_dir = insert_ephemeral_instance(state, id);
    let mut entry = test_persistent_entry(name, live_dir.clone());
    entry.id = id.to_string();
    state.persistent_registry.lock().unwrap().register(entry).unwrap();
    if let Some(info) = state.instances.lock().unwrap().get_mut(id) {
        info.persistent = true;
        info.name = name.to_string();
    }
    let child = tokio::process::Command::new("sh")
        .args(["-c", &format!("exit {code}")])
        .spawn()
        .expect("spawn child");
    state.instances.lock().unwrap().get_mut(id).unwrap().pid = child.id().unwrap();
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
        id.to_string(),
        name.to_string(),
        Arc::clone(state),
        state.run_dir.join("instances").join(format!("{id}.sock")),
        live_dir.clone(),
        retirement,
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), reaper)
        .await
        .unwrap()
        .unwrap();
    assert!(!state.instances.lock().unwrap().contains_key(id));
    live_dir
}

#[tokio::test]
async fn the_exit_reaper_moves_a_persisted_live_dir_under_persistent() {
    let (state, _dir) = make_test_state_with_tempdir();
    let live_dir = reap_persisted_live_session(&state, "settle-src", "settled", 0).await;

    let target = state.run_dir.join("persistent").join("settle-src");
    assert_eq!(
        registry_entry_dir(&state, "settled").as_deref(),
        Some(target.as_path()),
        "the entry must follow the directory"
    );
    assert!(target.join("marker").is_file(), "the session bytes moved with it");
    assert!(!live_dir.exists(), "nothing stays behind under sessions/");
    let (defunct, suspended) = state
        .persistent_registry
        .lock()
        .unwrap()
        .get("settled")
        .map(|entry| (entry.defunct, entry.suspended))
        .unwrap();
    assert!(!defunct);
    assert!(!suspended);
}

#[tokio::test]
async fn a_failed_settle_keeps_the_entry_on_the_live_dir() {
    // `persistent/<id>` already holds something: the rename fails and the
    // session must stay reachable where it is rather than vanish.
    let (state, _dir) = make_test_state_with_tempdir();
    let occupied = state.run_dir.join("persistent").join("blocked-src");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("squatter"), b"x").unwrap();

    let live_dir = reap_persisted_live_session(&state, "blocked-src", "blocked", 3).await;

    assert_eq!(
        registry_entry_dir(&state, "blocked").as_deref(),
        Some(live_dir.as_path())
    );
    assert!(live_dir.join("marker").is_file());
    assert!(occupied.join("squatter").is_file(), "the occupant is not overwritten");
    let last_error = state
        .persistent_registry
        .lock()
        .unwrap()
        .get("blocked")
        .and_then(|entry| entry.last_error.clone())
        .expect("a crash records why");
    assert!(
        last_error.contains(&live_dir.display().to_string()),
        "crash bookkeeping still reads the directory that exists: {last_error}"
    );
}

#[test]
fn settle_is_a_no_op_for_a_directory_already_under_persistent() {
    let (state, _dir) = make_test_state_with_tempdir();
    let home = state.run_dir.join("persistent").join("home-id");
    std::fs::create_dir_all(&home).unwrap();
    let mut entry = test_persistent_entry("home", home.clone());
    entry.id = "home-id".to_string();
    state.persistent_registry.lock().unwrap().register(entry).unwrap();

    let settled = crate::vm_lifecycle::settle_persistent_session_dir(&state, "home", &home);
    assert_eq!(settled, home);
    assert!(home.is_dir());
    let unknown = crate::vm_lifecycle::settle_persistent_session_dir(&state, "no-such-name", &home);
    assert_eq!(
        unknown, home,
        "an unregistered name settles to the directory it was given"
    );
}

/// A resume must settle before it launches: the reaper of the previous
/// process may not have run yet, and a process started from `sessions/<id>`
/// would lose its directory to that reaper's move.
#[test]
fn resume_settles_the_session_dir_before_spawning() {
    let body = include_str!("../vm_lifecycle/resume_process.rs");
    let settle = body
        .find("settle_persistent_session_dir(")
        .expect("resume settles the session dir");
    let spawn = body.find("Command::new(").expect("resume spawns capsem-process");
    assert!(settle < spawn, "resume_sandbox must settle before it spawns the child");
}

fn register_defunct_entry(state: &ServiceState, name: &str, session_dir: PathBuf) {
    let mut entry = test_persistent_entry(name, session_dir);
    entry.defunct = true;
    state.persistent_registry.lock().unwrap().register(entry).unwrap();
}

async fn purge_all(state: &Arc<ServiceState>, all: bool) -> PurgeResponse {
    handle_purge(
        crate::tests::operator_actor(),
        State(Arc::clone(state)),
        Json(PurgeRequest { all }),
    )
    .await
    .expect("purge completes")
    .0
}

#[tokio::test]
async fn purge_removes_a_defunct_session_under_the_persistent_root() {
    let (state, _dir) = make_test_state_with_tempdir();
    let session_dir = state.run_dir.join("persistent").join("gone");
    std::fs::create_dir_all(&session_dir).unwrap();
    std::fs::write(session_dir.join("marker"), b"x").unwrap();
    register_defunct_entry(&state, "gone", session_dir.clone());

    let response = purge_all(&state, false).await;
    assert_eq!(response.persistent_purged, 1);
    assert!(!session_dir.exists());
    assert!(!state.persistent_registry.lock().unwrap().contains("gone"));
}

#[tokio::test]
async fn purge_refuses_a_registry_session_dir_outside_the_run_roots() {
    // The registry is a JSON file under the user's home; a session_dir it
    // reports is data, not authority. Purge used to hand it straight to
    // remove_dir_all.
    let (state, dir) = make_test_state_with_tempdir();
    let outside = dir.path().join("outside-session");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("marker"), b"keep").unwrap();
    register_defunct_entry(&state, "escaped", outside.clone());

    let response = purge_all(&state, true).await;
    assert_eq!(response.persistent_purged, 0, "a refused delete is not a purge");
    assert!(
        outside.join("marker").is_file(),
        "purge must not delete outside the service roots"
    );
    assert!(
        state.persistent_registry.lock().unwrap().contains("escaped"),
        "an entry whose directory was not removed stays visible rather than silently vanishing"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn purge_refuses_a_symlinked_session_dir_under_the_persistent_root() {
    let (state, dir) = make_test_state_with_tempdir();
    let outside = dir.path().join("outside-target");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("marker"), b"keep").unwrap();
    let persistent_root = state.run_dir.join("persistent");
    std::fs::create_dir_all(&persistent_root).unwrap();
    let link = persistent_root.join("linked");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    register_defunct_entry(&state, "linked", link.clone());

    let response = purge_all(&state, false).await;
    assert_eq!(response.persistent_purged, 0);
    assert!(
        outside.join("marker").is_file(),
        "purge must not follow a symlink out of the root"
    );
}

#[test]
fn evicting_an_instance_hands_its_record_to_exactly_one_caller() {
    let state = make_test_state();
    insert_fake_instance(&state, "evicted-vm", 4242);

    let generation = state.instances.lock().unwrap().get("evicted-vm").unwrap().generation;
    let evicted = state
        .evict_instance("evicted-vm", generation)
        .expect("instance was running");
    assert_eq!(evicted.id, "evicted-vm");
    assert!(
        state.evict_instance("evicted-vm", generation).is_none(),
        "eviction is idempotent"
    );
}

#[test]
fn forgetting_a_persistent_entry_is_idempotent_and_writes_nothing_when_absent() {
    let (state, _dir) = make_test_state_with_tempdir();
    let registry_file = state.run_dir.join("persistent_registry.json");
    state.forget_persistent_entry("never-registered").unwrap();
    assert!(!registry_file.exists(), "an absent entry must not rewrite the registry");

    let entry = test_persistent_entry("kept", state.run_dir.join("persistent/kept"));
    state.persistent_registry.lock().unwrap().register(entry).unwrap();
    state.forget_persistent_entry("kept").unwrap();
    assert!(!state.persistent_registry.lock().unwrap().contains("kept"));
    assert!(!PersistentRegistry::load(registry_file).unwrap().contains("kept"));
    state.forget_persistent_entry("kept").unwrap();
}

/// A running, unsaved sandbox whose process and exit reaper are real.
fn insert_running_ephemeral(state: &Arc<ServiceState>, id: &str) -> (PathBuf, tokio::task::JoinHandle<()>) {
    let session_dir = insert_ephemeral_instance(state, id);
    let child = crate::tests::isolated_test_command("sleep")
        .arg("300")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let generation = {
        let mut instances = state.instances.lock().unwrap();
        let info = instances.get_mut(id).unwrap();
        info.pid = child.id().unwrap();
        let generation = info.generation;
        drop(instances);
        generation
    };
    let retirement = state.retirements.register(id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        Arc::clone(state),
        state.instance_socket_path(id).unwrap(),
        session_dir.clone(),
        retirement,
    );
    (session_dir, reaper)
}

fn saved_marker(state: &ServiceState, name: &str) -> Vec<u8> {
    let dir = registry_entry_dir(state, name).expect("the sandbox stays saved");
    std::fs::read(dir.join("marker")).unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
}

#[tokio::test]
async fn a_plain_purge_keeps_a_sandbox_saved_while_the_purge_was_waiting() {
    let (state, _dir) = make_test_state_with_tempdir();
    install_test_runtime_assets(&state);
    let (_, reaper) = insert_running_ephemeral(&state, "saved-late");

    // Another sandbox is being torn down; the purge has listed its targets.
    let teardown = state.shutdown_lock.lock().await;
    let purge_state = Arc::clone(&state);
    let purge = tokio::spawn(async move { purge_all(&purge_state, false).await });
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(!purge.is_finished());
    let _ = persist(&state, "saved-late", "kept").await.expect("save succeeds");
    drop(teardown);
    let response = purge.await.unwrap();

    assert_eq!(response.purged, 0);
    assert_eq!(saved_marker(&state, "kept"), b"saved-late");
    assert!(
        state.instances.lock().unwrap().contains_key("saved-late"),
        "a plain purge does not stop a saved sandbox"
    );
    reaper.abort();
}

#[tokio::test]
async fn a_sandbox_saved_while_it_ran_moves_home_when_it_stops() {
    let (state, _dir) = make_test_state_with_tempdir();
    install_test_runtime_assets(&state);
    let (live_dir, reaper) = insert_running_ephemeral(&state, "stop-saved");
    let _ = persist(&state, "stop-saved", "kept").await.expect("save succeeds");

    let response = handle_stop(
        crate::tests::operator_actor(),
        State(Arc::clone(&state)),
        Path("stop-saved".into()),
    )
    .await
    .expect("stop succeeds")
    .0;
    reaper.await.unwrap();

    assert!(response.persistent);
    assert_eq!(saved_marker(&state, "kept"), b"stop-saved");
    // The reaper started under the sandbox's first name and must still find it.
    assert!(!live_dir.exists(), "an exited saved sandbox moves under persistent/");
}

/// Start `request`, drop it once it has claimed the sandbox, as a client that
/// hangs up does.
async fn hang_up_midway<T>(state: &Arc<ServiceState>, id: &str, request: impl std::future::Future<Output = T>) {
    let mut request = Box::pin(request);
    while state.instances.lock().unwrap().contains_key(id) {
        assert!(futures::poll!(request.as_mut()).is_pending());
        tokio::task::yield_now().await;
    }
}

/// Bounds only a teardown that never happens.
async fn eventually(what: &str, done: impl Fn() -> bool) {
    capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("teardown-finishes", std::time::Duration::from_secs(20)),
        || std::future::ready(done().then_some(())),
    )
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

#[tokio::test]
async fn a_client_that_hangs_up_during_a_stop_leaves_no_files_behind() {
    let (state, _dir) = make_test_state_with_tempdir();
    let (session_dir, _reaper) = insert_running_ephemeral(&state, "stop-hangup");

    let stop = handle_stop(
        crate::tests::operator_actor(),
        State(Arc::clone(&state)),
        Path("stop-hangup".into()),
    );
    hang_up_midway(&state, "stop-hangup", stop).await;

    eventually("the stopped sandbox's files stay on disk", || !session_dir.exists()).await;
}

#[tokio::test]
async fn a_client_that_hangs_up_during_a_delete_still_deletes_the_sandbox() {
    let (state, _dir) = make_test_state_with_tempdir();
    install_test_runtime_assets(&state);
    let (_, _reaper) = insert_running_ephemeral(&state, "delete-hangup");
    let _ = persist(&state, "delete-hangup", "doomed").await.expect("save succeeds");

    let delete = handle_delete(
        crate::tests::operator_actor(),
        State(Arc::clone(&state)),
        Path("delete-hangup".into()),
    );
    hang_up_midway(&state, "delete-hangup", delete).await;

    eventually("the deleted sandbox is still listed", || {
        registry_entry_dir(&state, "doomed").is_none()
    })
    .await;
    assert!(!state.run_dir.join("persistent").join("delete-hangup").exists());
}

#[tokio::test]
async fn a_save_is_refused_once_a_stop_has_claimed_the_sandbox() {
    let (state, _dir) = make_test_state_with_tempdir();
    install_test_runtime_assets(&state);
    let session_dir = insert_ephemeral_instance(&state, "claimed");
    let generation = state.instances.lock().unwrap().get("claimed").unwrap().generation;
    let mut entry = test_persistent_entry("too-late", session_dir);
    entry.id = "claimed".into();
    state.evict_instance("claimed", generation).unwrap();

    let refused = crate::vm_lifecycle::claim_persistent_name(&state, entry, generation).unwrap_err();

    assert_eq!(refused.status, StatusCode::NOT_FOUND);
    assert!(registry_entry_dir(&state, "too-late").is_none());
}

#[tokio::test]
async fn deleting_a_sandbox_saved_while_it_ran_leaves_no_files() {
    let (state, _dir) = make_test_state_with_tempdir();
    install_test_runtime_assets(&state);
    let (live_dir, reaper) = insert_running_ephemeral(&state, "delete-saved");
    let _ = persist(&state, "delete-saved", "doomed").await.expect("save succeeds");

    let _ = handle_delete(
        crate::tests::operator_actor(),
        State(Arc::clone(&state)),
        Path("delete-saved".into()),
    )
    .await
    .expect("delete succeeds");
    reaper.await.unwrap();

    assert!(registry_entry_dir(&state, "doomed").is_none());
    assert!(!live_dir.exists());
    assert!(
        !state.run_dir.join("persistent").join("delete-saved").exists(),
        "delete must follow the directory its own exit moved"
    );
}

#[tokio::test]
async fn a_save_the_disk_refuses_can_be_tried_again() {
    let (state, _dir) = make_test_state_with_tempdir();
    install_test_runtime_assets(&state);
    let session_dir = insert_ephemeral_instance(&state, "retry");
    let registry_file = state.run_dir.join("persistent_registry.json");
    let _ = std::fs::remove_file(&registry_file);
    std::fs::create_dir(&registry_file).unwrap();

    let refused = persist(&state, "retry", "kept").await.unwrap_err();
    assert_eq!(refused.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_still_ephemeral(&state, "retry", &session_dir);
    assert!(registry_entry_dir(&state, "kept").is_none());

    std::fs::remove_dir(&registry_file).unwrap();
    let _ = persist(&state, "retry", "kept")
        .await
        .expect("the second save succeeds");
    assert_eq!(
        registry_entry_dir(&state, "kept").as_deref(),
        Some(session_dir.as_path())
    );
}
