use super::ShutdownMode;

#[test]
fn discarding_state_does_not_wait_for_a_flush() {
    // Nothing to preserve: the session directory is about to be removed, so a
    // guest sync buys nothing and the budget stays short.
    assert!(!ShutdownMode::Discard.retains_state());
    assert!(ShutdownMode::Discard.exit_timeout().as_secs() <= 2);
}

#[test]
fn retaining_state_waits_long_enough_for_a_slow_disk_to_flush() {
    // The budget exists so the guest can sync before teardown. At five seconds
    // it was sized for an idle developer machine: on a loaded CI runner with
    // several VMs competing for I/O the sync did not finish, the guest was
    // SIGKILLed, and a persistent VM came back missing files it had
    // acknowledged writing -- reported as "first resume lost files written
    // before first stop".
    //
    // A fixed number cannot be right for every disk, so this asserts only that
    // it is not sized for a fast one.
    assert!(ShutdownMode::Retain.retains_state());
    assert!(
        ShutdownMode::Retain.exit_timeout().as_secs() >= 30,
        "a state-retaining stop must outlast a slow guest sync, got {}s",
        ShutdownMode::Retain.exit_timeout().as_secs()
    );
}

#[test]
fn a_retaining_stop_waits_far_longer_than_a_discarding_one() {
    assert!(ShutdownMode::Retain.exit_timeout() > ShutdownMode::Discard.exit_timeout() * 10);
}

#[test]
fn a_service_stop_gives_a_kept_sandbox_as_long_as_its_own_stop() {
    let kept = ShutdownMode::for_service_stop(true);
    assert_eq!(kept.exit_timeout(), ShutdownMode::Retain.exit_timeout());
    assert!(kept.retains_state());
    let temporary = ShutdownMode::for_service_stop(false);
    assert!(temporary.exit_timeout().as_secs() <= 2);
}

#[test]
fn the_sandbox_process_gives_up_before_it_is_killed() {
    // It still has to stop the VM and close the session ledger after the guest
    // reports, so its own wait must end well inside the service's.
    assert!(ShutdownMode::Retain.exit_timeout().as_secs() >= capsem_proto::SHUTDOWN_COMPLETE_TIMEOUT_SECS + 10);
}

#[test]
fn failed_create_keeps_evidence_without_a_persistent_guest_flush_wait() {
    assert!(ShutdownMode::FailedCreate.retains_state());
    assert_eq!(
        ShutdownMode::FailedCreate.exit_timeout(),
        ShutdownMode::ServiceStopTemporary.exit_timeout()
    );
    assert!(ShutdownMode::FailedCreate.exit_timeout() < ShutdownMode::Retain.exit_timeout());
}
