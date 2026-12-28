use super::*;

#[test]
fn only_nvidia_on_wayland_without_a_user_choice_is_changed() {
    let display = Some(OsStr::new("wayland-0"));
    assert!(is_affected(true, display, None));
    assert!(!is_affected(false, display, None), "another driver");
    assert!(!is_affected(true, None, None), "X11");
    assert!(!is_affected(true, Some(OsStr::new("")), None), "X11");
    assert!(!is_affected(true, display, Some(OsStr::new("0"))), "the user's choice");
}
