use super::*;

#[test]
fn injection_openapi_declares_write_only_material_and_reference_only_response() {
    let doc = serde_json::to_value(crate::openapi()).unwrap();
    assert_eq!(
        doc["paths"]["/credentials/inject"]["post"]["operationId"],
        "injectCredential"
    );
    assert_eq!(
        doc["components"]["schemas"]["CredentialInjectRequest"]["properties"]["value"]["writeOnly"],
        true
    );
    let response = &doc["components"]["schemas"]["CredentialInjectResponse"]["properties"];
    assert_eq!(response.as_object().unwrap().len(), 3);
    assert!(response["value"].is_null());
}

#[test]
fn injection_contract_defaults_to_file_and_never_debugs_material() {
    let request: CredentialInjectRequest =
        serde_json::from_str(
            r#"{"binding":{"origin":"https://tickets.example","placement":{"kind":"header","name":"authorization"}},"value":"private-token"}"#,
        ).unwrap();
    assert_eq!(request.storage, CredentialStorage::File);
    assert!(!format!("{request:?}").contains("private-token"));
    assert!(
        serde_json::from_str::<CredentialInjectRequest>(r#"{"provider":"invalid","value":"private-token"}"#).is_err()
    );
    assert!(serde_json::from_str::<CredentialInjectRequest>(
        r#"{"binding":{"origin":"https://tickets.example","placement":{"kind":"header","name":"authorization"}},"value":"private-token","unexpected":true}"#
    )
    .is_err());
    let response = CredentialInjectResponse {
        credential_ref: "credential:http:opaque".into(),
        storage: CredentialStorage::Memory,
        binding_id: "00000000-0000-4000-8000-000000000002".into(),
    };
    let encoded = serde_json::to_value(response).unwrap();
    assert_eq!(encoded["storage"], "memory");
    assert_eq!(encoded["binding_id"], "00000000-0000-4000-8000-000000000002");
    assert_eq!(encoded.as_object().unwrap().len(), 3);
}
