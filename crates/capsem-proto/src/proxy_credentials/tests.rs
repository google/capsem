use super::*;

#[test]
fn bounded_substitution_request_validates() {
    let request = ProxyCredentialRequest {
        request_id: 2,
        domain: "storage.example".to_string(),
        https_port: Some(443),
        headers: vec![ProxyHeader::new(
            "authorization",
            format!("Bearer credential:http:{}", "a".repeat(64)).into_bytes(),
        )],
        query: None,
    };
    request.validate().unwrap();
    assert_eq!(request.request_id(), 2);
}

#[test]
fn optional_fields_are_omitted_from_named_frames() {
    let request = ProxyCredentialRequest {
        request_id: 2,
        domain: "storage.example".to_string(),
        https_port: None,
        headers: vec![],
        query: None,
    };
    let encoded = rmp_serde::to_vec_named(&request).unwrap();
    let fields: serde_json::Value = rmp_serde::from_slice(&encoded).unwrap();
    assert_eq!(
        fields,
        serde_json::json!({"request_id":2, "domain":"storage.example", "headers":[]})
    );
}

#[test]
fn oversized_or_uncorrelated_values_fail_closed() {
    let mut request = ProxyCredentialRequest {
        request_id: 0,
        domain: "storage.example".to_string(),
        https_port: Some(443),
        headers: vec![ProxyHeader::new("x-fixture", vec![0; MAX_CREDENTIAL_VALUE_BYTES + 1])],
        query: None,
    };
    assert_eq!(request.validate(), Err(ProxyCredentialProtocolError::ZeroRequestId));
    request.request_id = 1;
    assert_eq!(request.validate(), Err(ProxyCredentialProtocolError::FieldTooLong));
    assert!(ProxyCredentialResponse::rejected(0, "no").is_err());
    assert!(ProxyCredentialResponse::rejected(1, "x".repeat(MAX_CREDENTIAL_ERROR_BYTES + 1)).is_err());
}
