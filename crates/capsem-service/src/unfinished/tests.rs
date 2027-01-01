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
    let registered = copied(&state, "registered");
    let entry = test_persistent_entry("kept", registered.clone());
    std::mem::forget(state.begin_saved_sandbox(&entry.id).unwrap());
    let listed = copied(&state, &entry.id);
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
