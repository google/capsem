use super::*;
use crate::tests::{make_test_state_with_tempdir, test_persistent_entry};

fn save(state: &ServiceState, name: &str, suspended: bool) -> PathBuf {
    let id = capsem_crypto::uuid_v4().to_string();
    let session_dir = state.run_dir.join("persistent").join(&id);
    std::fs::create_dir_all(session_dir.join("owner")).unwrap();
    let mut entry = test_persistent_entry(name, session_dir.clone());
    entry.id = id;
    entry.suspended = suspended;
    entry.checkpoint_path = suspended.then(|| RESUME_CHECKPOINT_NAME.to_string());
    state.persistent_registry.lock().unwrap().register(entry).unwrap();
    session_dir
}

fn write_checkpoint(session_dir: &StdPath, complete: bool) {
    let checkpoint = session_dir.join(RESUME_CHECKPOINT_NAME);
    std::fs::write(&checkpoint, b"memory").unwrap();
    if complete {
        std::fs::write(checkpoint_complete_path(&checkpoint), b"ok\n").unwrap();
    }
}

/// What the next service start reads.
fn on_disk(state: &ServiceState, name: &str) -> PersistentVmEntry {
    let registry = PersistentRegistry::load(state.run_dir.join("persistent_registry.json")).unwrap();
    registry.get(name).unwrap().clone()
}

#[test]
fn a_resume_cut_short_after_it_used_the_checkpoint_leaves_a_stopped_vm() {
    let (state, _dir) = make_test_state_with_tempdir();
    save(&state, "consumed", true);
    let half_removed = save(&state, "half-removed", true);
    write_checkpoint(&half_removed, false);

    state.reconcile_saved_sessions();

    for name in ["consumed", "half-removed"] {
        let entry = on_disk(&state, name);
        assert!(!entry.suspended && entry.checkpoint_path.is_none(), "{entry:?}");
        assert!(!entry.defunct);
    }
}

#[test]
fn a_suspend_that_finished_as_the_service_died_is_recorded() {
    let (state, _dir) = make_test_state_with_tempdir();
    write_checkpoint(&save(&state, "finished", false), true);
    write_checkpoint(&save(&state, "unfinished", false), false);

    state.reconcile_saved_sessions();

    let available = capsem_proto::warm_suspend_available();
    let finished = on_disk(&state, "finished");
    assert_eq!(finished.suspended, available);
    assert_eq!(finished.checkpoint_path.is_some(), available);
    assert!(!on_disk(&state, "unfinished").suspended);
}

#[test]
fn a_cold_boot_discards_memory_saved_before_it() {
    let (state, _dir) = make_test_state_with_tempdir();
    let session_dir = save(&state, "stale", false);
    write_checkpoint(&session_dir, true);
    let entry = state.persistent_registry.lock().unwrap().get("stale").unwrap().clone();

    let mut command = tokio::process::Command::new("true");
    crate::vm_lifecycle::resume_process::configure_resume_workload(&mut command, &entry).unwrap();

    assert!(!has_complete_checkpoint(&session_dir));
    assert!(!session_dir.join(RESUME_CHECKPOINT_NAME).exists());
    assert_eq!(command.as_std().get_args().count(), 0, "a cold boot restores nothing");
}

#[test]
fn a_session_moved_just_before_a_crash_is_found_again() {
    let (state, _dir) = make_test_state_with_tempdir();
    let home = save(&state, "moved", false);
    let gone = save(&state, "gone", false);
    std::fs::remove_dir_all(&gone).unwrap();
    {
        let mut registry = state.persistent_registry.lock().unwrap();
        let entry = registry.get_mut("moved").unwrap();
        entry.session_dir = state.run_dir.join("sessions").join(&entry.id);
        registry.save().unwrap();
    }

    state.reconcile_saved_sessions();

    assert_eq!(on_disk(&state, "moved").session_dir, home);
    assert_eq!(
        on_disk(&state, "gone").session_dir,
        gone,
        "nothing is invented for lost files"
    );
}
