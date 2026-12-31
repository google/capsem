use super::clock_needs_setting;

#[test]
fn a_correct_clock_is_left_alone() {
    let at = |secs: u64, millis: u64| std::time::UNIX_EPOCH + std::time::Duration::from_millis(secs * 1000 + millis);
    // The host truncates to whole seconds: being ahead of it is normal.
    assert!(!clock_needs_setting(at(1000, 0), 1000));
    assert!(!clock_needs_setting(at(1000, 999), 1000));
    assert!(!clock_needs_setting(at(1001, 500), 1000), "the message took a while");
}

#[test]
fn a_wrong_clock_is_set() {
    let at = |secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    assert!(clock_needs_setting(at(0), 1000), "no real-time clock at boot");
    assert!(clock_needs_setting(at(1000), 4600), "resumed an hour later");
    assert!(clock_needs_setting(at(1000), 1001), "resumed a second later");
    assert!(clock_needs_setting(at(4600), 1000), "ahead of the host");
}
