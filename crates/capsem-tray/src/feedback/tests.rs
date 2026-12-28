use super::*;

#[test]
fn polling_preserves_action_failure_until_an_explicit_success() {
    let mut feedback = ActionFeedback::default();
    feedback.record(Some("Resume failed: checkpoint incompatible".into()));
    for service in ["running", "unavailable", "running"] {
        let mut status = crate::menu::tests::make_service_status(service, vec![]);
        feedback.apply(&mut status);
        assert_eq!(serde_json::to_value(status.info.service).unwrap(), service);
        let spec = crate::menu::menu_spec(&status);
        assert!(spec.iter().any(|entry| matches!(entry, crate::menu::MenuEntry::Item { id, label, enabled: false } if id == "action-error" && label.contains("checkpoint incompatible"))));
    }
    feedback.record(None);
    let mut status = crate::menu::tests::make_service_status("running", vec![]);
    feedback.apply(&mut status);
    assert!(status.action_error.is_none());
    assert!(feedback.message().is_none());
}
