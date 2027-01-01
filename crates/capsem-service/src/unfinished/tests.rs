use super::*;
use crate::tests::{make_test_state_with_tempdir, test_persistent_entry};

fn copied(state: &ServiceState, id: &str) -> PathBuf {
    let directory = state.run_dir.join("persistent").join(id);
    std::fs::create_dir_all(directory.join("system")).unwrap();
    std::fs::write(directory.join("system/rootfs.img"), b"disk").unwrap();
    directory
}

fn records(state: &ServiceState) -> usize {
    std::fs::read_dir(state.unfinished_dir()).map_or(0, Iterator::count)
}

#[test]
fn a_start_removes_only_what_was_begun_and_never_registered() {
    let (state, _dir) = make_test_state_with_tempdir();
    // Killed: the record's owner never ran its destructor.
    std::mem::forget(state.begin_saved_sandbox("killed").unwrap());
    let killed = copied(&state, "killed");
    // Killed between the registration and the end of the record.
    let mut entry = test_persistent_entry("kept", PathBuf::new());
    std::mem::forget(state.begin_saved_sandbox(&entry.id).unwrap());
    let listed = copied(&state, &entry.id);
    entry.session_dir.clone_from(&listed);
    state.persistent_registry.lock().unwrap().register(entry).unwrap();
    // Unknown, and not recorded: not this code's to judge.
    let unknown = copied(&state, "unknown");

    state.remove_unfinished_sandboxes();

    assert!(!killed.exists(), "the unfinished copy stayed on disk");
    assert!(listed.exists(), "a registered sandbox was removed");
    assert!(unknown.exists(), "an unrecorded directory was removed");
    assert_eq!(records(&state), 0);
}

#[test]
fn a_finished_or_cleaned_up_sandbox_leaves_no_record() {
    let (state, _dir) = make_test_state_with_tempdir();
    let finished = state.begin_saved_sandbox("finished").unwrap();
    copied(&state, "finished");
    finished.finish();
    assert_eq!(records(&state), 0);

    drop(state.begin_saved_sandbox("failed-and-removed").unwrap());
    assert_eq!(records(&state), 0);

    let abandoned = state.begin_saved_sandbox("failed-and-left").unwrap();
    let left = copied(&state, "failed-and-left");
    drop(abandoned);
    assert_eq!(records(&state), 1);
    state.remove_unfinished_sandboxes();
    assert!(!left.exists());
}

#[tokio::test]
async fn a_start_retires_a_lost_temporary_sandbox_and_nothing_else() {
    let (state, _dir) = make_test_state_with_tempdir();
    let sessions = state.run_dir.join("sessions");
    let make = |name: &str| {
        let directory = sessions.join(name);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("process.log"), b"last words").unwrap();
        directory
    };
    let lost = make("11111111-1111-4111-8111-111111111111");
    let proxy = make("proxy-22222222222242228222222222222222");
    let evidence = make("33333333-3333-4333-8333-333333333333-failed-20270101-000000-aaaa");
    let managed = make("44444444-4444-4444-8444-444444444444");
    let foreign = make("notes");
    let mut entry = test_persistent_entry("saved-while-running", PathBuf::new());
    let saved = make(&entry.id);
    entry.session_dir.clone_from(&saved);
    state.persistent_registry.lock().unwrap().register(entry).unwrap();

    let recovering = [managed.file_name().unwrap().to_str().unwrap().to_owned()].into();
    state.retire_lost_sandboxes_except(&recovering);

    for kept in [&evidence, &managed, &foreign, &saved] {
        assert!(kept.exists(), "{} was moved", kept.display());
    }
    for gone in [&lost, &proxy] {
        assert!(!gone.exists(), "{} stayed", gone.display());
        let id = gone.file_name().unwrap().to_str().unwrap();
        let kept = crate::find_failed_session_dir(&state.run_dir, id).expect("its logs are kept");
        assert_eq!(std::fs::read(kept.join("process.log")).unwrap(), b"last words");
    }
}

/// Managed recovery finds its VM by the directory this would move.
#[tokio::test]
async fn a_managed_sandbox_waits_for_its_own_recovery() {
    use capsem_core::managed_sessions::{Capability, LeaseClock, LeasePolicy, Registry, Reservation, VmBinding};
    let (state, _dir) = make_test_state_with_tempdir();
    let id = "55555555-5555-4555-8555-555555555555";
    let directory = state.run_dir.join("sessions").join(id);
    std::fs::create_dir_all(&directory).unwrap();
    let registry = Registry::open(&state.run_dir.join("managed-ownership")).unwrap();
    let Reservation::New(ticket) = registry
        .reserve(capsem_crypto::uuid_v4(), &Capability::from_bytes([7; 32]))
        .unwrap()
    else {
        panic!("fixture reservation already exists")
    };
    let clock = LeaseClock::new(100, std::time::Instant::now());
    let lease = LeasePolicy::new(std::time::Duration::from_secs(300)).unwrap();
    registry.start_lease(&ticket, lease, clock).unwrap();
    registry.begin_create(&ticket, clock).unwrap();
    let binding = VmBinding::new(id.into(), capsem_crypto::uuid_v4()).unwrap();
    registry.prepare_spawn(&ticket, binding, clock).unwrap();
    drop(registry);

    state.retire_lost_sandboxes().await;

    assert!(directory.exists());
}
