use super::*;

#[test]
fn login_respects_the_live_credential_broker_setting() {
    use capsem_core::net::policy_config::SecurityPluginConfig;
    use capsem_core::security_engine::SecurityPluginPolicy;
    let disabled = SecurityPluginPolicy::from(std::collections::BTreeMap::from([(
        "credential_broker".into(),
        SecurityPluginConfig::default(),
    )]));
    assert!(!allowed(&disabled));
    assert!(allowed(&SecurityPluginPolicy::default()));
}

fn submission(ticket: char) -> CredentialLoginSubmission {
    serde_json::from_value(serde_json::json!({
        "ticket": ticket.to_string().repeat(64),
        "value": "fixture-login-token",
    }))
    .unwrap()
}

#[tokio::test]
async fn only_an_armed_ticket_can_deliver_once_on_its_owner_channel() {
    let inbox = LoginInbox::default();
    let other = LoginInbox::default();
    assert!(!inbox.deliver(submission('a')));
    let mut armed = inbox.arm(submission('a').ticket).unwrap();
    assert!(inbox.arm(submission('b').ticket).is_none());
    assert!(!inbox.deliver(submission('b')));
    assert!(!other.deliver(submission('a')));
    assert!(inbox.deliver(submission('a')));
    assert!(!inbox.deliver(submission('a')));
    assert_eq!(armed.receive().await.unwrap().as_str(), "fixture-login-token");
    drop(armed);
    assert!(!inbox.deliver(submission('a')));
    assert!(inbox.arm(submission('b').ticket).is_some());
}

#[tokio::test]
async fn dropping_the_owner_wait_discards_its_ticket() {
    let inbox = LoginInbox::default();
    let dropped = inbox.arm(submission('a').ticket).unwrap();
    drop(dropped);
    assert!(!inbox.deliver(submission('a')));
    let mut cancelled = inbox.arm(submission('b').ticket).unwrap();
    inbox.cancel();
    assert!(cancelled.receive().await.is_none());
    assert!(!inbox.deliver(submission('b')));
}
