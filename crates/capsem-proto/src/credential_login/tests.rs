use super::*;

#[test]
fn login_submission_round_trip_hides_the_ticket_and_material_from_debug() {
    let ticket = "a".repeat(LOGIN_TICKET_LENGTH);
    let submission: CredentialLoginSubmission = serde_json::from_value(serde_json::json!({
        "ticket": ticket, "value": "fixture-login-material",
    }))
    .unwrap();
    submission.ticket.validate().unwrap();
    let message = crate::GuestToHost::CredentialLogin { submission };
    let encoded = crate::encode_guest_msg(&message).unwrap();
    let decoded = crate::decode_guest_msg(&encoded[4..]).unwrap();
    assert!(!format!("{decoded:?}").contains(&ticket));
    assert!(!format!("{decoded:?}").contains("fixture-login-material"));
    let crate::GuestToHost::CredentialLogin { submission } = decoded else {
        panic!("wrong credential login message");
    };
    assert_eq!(submission.value.as_str(), "fixture-login-material");
}

#[test]
fn login_submission_rejects_oversized_or_control_character_material() {
    for value in [
        "x".repeat(MAX_LOGIN_MATERIAL_BYTES + 1),
        "fixture\nmaterial".into(),
        String::new(),
    ] {
        assert!(serde_json::from_value::<CredentialLoginSubmission>(serde_json::json!({
            "ticket": "a".repeat(LOGIN_TICKET_LENGTH), "value": value,
        }))
        .is_err());
    }
    assert!(LoginTicket::new("g".repeat(LOGIN_TICKET_LENGTH)).is_err());
}
