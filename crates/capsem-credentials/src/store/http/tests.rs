use super::*;

#[test]
fn rotation_updates_material_without_granting_new_access_and_revocation_removes_it() {
    let store = CredentialStore::default();
    let placement = HttpCredentialPlacement::Header("authorization".into());
    let origin = Url::parse("https://tickets.example/issues").unwrap();
    let credential = store
        .register_http(
            HttpCredentialBinding::new("https://tickets.example", placement.clone()).unwrap(),
            "first-fixture",
            CredentialPersistence::Memory,
        )
        .unwrap();
    let approved = [credential.id];
    let reference = store.http_reference(credential.id, &approved).unwrap().unwrap();
    assert!(store.rotate_http(credential.id, "second-fixture").unwrap());
    assert_eq!(
        store.http_reference(credential.id, &approved).unwrap().as_deref(),
        Some(reference.as_str())
    );
    assert!(store
        .resolve_http(&[], &reference, &origin, &placement)
        .unwrap()
        .is_none());
    assert_eq!(
        store
            .resolve_http(&approved, &reference, &origin, &placement)
            .unwrap()
            .unwrap()
            .as_str(),
        "second-fixture"
    );
    assert!(store.revoke_http(credential.id).unwrap());
    assert!(!store.revoke_http(credential.id).unwrap());
    assert!(!store.rotate_http(credential.id, "third-fixture").unwrap());
    assert!(store
        .resolve_http(&approved, &reference, &origin, &placement)
        .unwrap()
        .is_none());
    assert!(store.http_metadata(credential.id).unwrap().is_none());
}

#[test]
fn only_authorized_binding_provides_the_reference_and_material() {
    let store = CredentialStore::default();
    let header = HttpCredentialPlacement::Header("authorization".into());
    let origin = Url::parse("https://tickets.example/issues").unwrap();
    let record = store
        .register_http(
            HttpCredentialBinding::new("https://tickets.example", header.clone()).unwrap(),
            "fixture-value",
            CredentialPersistence::Memory,
        )
        .unwrap();
    assert!(!format!("{record:?}").contains("fixture-value"));
    assert_eq!(store.http_metadata(record.id).unwrap().unwrap(), record);
    assert_eq!(store.http_reference(record.id, &[]).unwrap(), None);
    let reference = store.http_reference(record.id, &[record.id]).unwrap().unwrap();
    assert!(is_http_credential_reference(&reference));
    assert!(store.resolve_http(&[], &reference, &origin, &header).unwrap().is_none());
    let material = store
        .resolve_http(&[record.id], &reference, &origin, &header)
        .unwrap()
        .unwrap();
    assert_eq!(material.as_str(), "fixture-value");
}

#[test]
fn each_registration_has_a_distinct_opaque_reference() {
    let store = CredentialStore::default();
    let binding = HttpCredentialBinding::new(
        "https://tickets.example",
        HttpCredentialPlacement::Header("authorization".into()),
    )
    .unwrap();
    let first = store
        .register_http(binding.clone(), "fixture-value", CredentialPersistence::Memory)
        .unwrap();
    let second = store
        .register_http(binding, "fixture-value", CredentialPersistence::Memory)
        .unwrap();
    assert_ne!(
        store.http_reference(first.id, &[first.id]).unwrap(),
        store.http_reference(second.id, &[second.id]).unwrap(),
    );
}
