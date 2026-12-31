use super::{
    boot_completed, boot_failure_summary, prepare_boot_witness, prepare_owner_state_dir, record_boot_completed,
};

#[test]
fn owner_state_is_a_private_host_only_subdirectory() {
    use std::os::unix::fs::PermissionsExt as _;

    let session = tempfile::tempdir().unwrap();
    let owner = prepare_owner_state_dir(session.path()).unwrap();
    assert_eq!(owner, session.path().join("owner"));
    assert_eq!(std::fs::metadata(owner).unwrap().permissions().mode() & 0o777, 0o700);
}

#[test]
fn boot_failure_summary_returns_the_last_line_that_says_something() {
    let tail = "INFO capsem_process: booting\n\
                INFO capsem_process: resolving assets\n\
                ERROR capsem_process: failed to build VmConfig: rootfs hash mismatch\n";

    assert_eq!(
        boot_failure_summary(tail),
        "ERROR capsem_process: failed to build VmConfig: rootfs hash mismatch"
    );
}

#[test]
fn boot_failure_summary_skips_the_blank_tail_a_crash_leaves_behind() {
    let tail = "ERROR capsem_process: vz launch rejected\n\r\n   \n\n";

    assert_eq!(boot_failure_summary(tail), "ERROR capsem_process: vz launch rejected");
}

#[test]
fn boot_failure_summary_names_an_empty_log_rather_than_returning_nothing() {
    // A crash that produced no output must still log something an operator
    // can act on -- an empty string in a log line reads as a missing field.
    assert_eq!(boot_failure_summary(""), "(log empty)");
    assert_eq!(boot_failure_summary("  \n\n \r\n"), "(log empty)");
}

#[test]
fn boot_witness_is_empty_until_the_owner_records_completion() {
    let session = tempfile::tempdir().unwrap();
    assert!(!boot_completed(session.path()), "no record, no completed boot");

    let mut witness = prepare_boot_witness(session.path()).unwrap();
    assert!(!boot_completed(session.path()), "emptied for the new boot");

    record_boot_completed(&mut witness).unwrap();
    assert!(boot_completed(session.path()));

    let _next_boot = prepare_boot_witness(session.path()).unwrap();
    assert!(!boot_completed(session.path()), "next boot starts unrecorded");
}
