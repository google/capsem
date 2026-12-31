use super::{boot_failure_summary, prepare_owner_state_dir};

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
fn boot_failure_summary_finds_the_error_among_routine_records() {
    let error =
        r#"{"level":"ERROR","fields":{"message":"vsock failed","error":"initial handshake failed"},"target":"p"}"#;
    let routine = r#"{"level":"INFO","fields":{"message":"terminal bridge: closed"},"target":"p"}"#;
    let last = r#"{"level":"DEBUG","fields":{"message":"security rule matched"},"target":"p"}"#;

    let summary = |lines: &[&str]| boot_failure_summary(&lines.join("\n")).into_owned();
    assert_eq!(
        summary(&[error, routine, last]),
        "vsock failed: initial handshake failed"
    );
    assert_eq!(
        summary(&[error, last, "the VM owner was killed (signal: 9 (SIGKILL))"]),
        "the VM owner was killed (signal: 9 (SIGKILL))",
        "text the logger did not write ended the process"
    );
    assert_eq!(
        summary(&[routine, last]),
        "security rule matched",
        "nothing better to show"
    );
}

#[test]
fn boot_failure_summary_names_the_cause_in_a_console_and_not_its_consequence() {
    let panic = "Kernel panic - not syncing: Attempted to kill init! exitcode=0x00000100\n\
                 Kernel Offset: 0x6600000 from 0xffffffff81000000\n\
                 ---[ end Kernel panic - not syncing: Attempted to kill init! ]---\n";
    assert!(boot_failure_summary(panic).starts_with("Kernel panic - not syncing"));

    let console = format!("[capsem-init] FATAL: /dev/vdb (system overlay) not attached\n{panic}");
    assert_eq!(
        boot_failure_summary(&console),
        "[capsem-init] FATAL: /dev/vdb (system overlay) not attached"
    );
}

#[test]
fn boot_failure_summary_names_an_empty_log_rather_than_returning_nothing() {
    // A crash that produced no output must still log something an operator
    // can act on -- an empty string in a log line reads as a missing field.
    assert_eq!(boot_failure_summary(""), "(log empty)");
    assert_eq!(boot_failure_summary("  \n\n \r\n"), "(log empty)");
}
