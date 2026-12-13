use std::os::unix::net::UnixStream;

use capsem_foundation::ipc_channel;
use capsem_proto::proxy_credentials::{ProxyCredentialRequest, ProxyCredentialResponse, ProxyHeader};

#[tokio::test]
async fn provider_registration_does_not_authorize_proxy_replay() {
    use capsem_credentials::{CredentialPersistence, CredentialProvider, CredentialStore};

    let _lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let store = CredentialStore::global();
    store.clear_for_test();
    let reference = store
        .inject(
            CredentialProvider::OpenAi,
            "fixture-only-key",
            CredentialPersistence::Memory,
        )
        .unwrap();
    let result = super::dispatch(
        ProxyCredentialRequest {
            request_id: 6,
            domain: "api.openai.com".into(),
            https_port: Some(443),
            headers: vec![ProxyHeader::new(
                "authorization",
                format!("Bearer {reference}").into_bytes(),
            )],
            query: None,
        },
        &[],
    );
    store.clear_for_test();
    assert!(result.is_err(), "a provider name supplied no sandbox binding");
}

#[tokio::test]
async fn substitution_round_trip_preserves_unbrokered_headers_and_query() {
    let (service, client) = UnixStream::pair().unwrap();
    let serving = tokio::spawn(super::serve(service, None));
    let (sender, receiver) =
        ipc_channel::channel_from_std::<ProxyCredentialRequest, ProxyCredentialResponse>(client).unwrap();
    sender
        .send(ProxyCredentialRequest {
            request_id: 7,
            domain: "example.com".to_string(),
            https_port: None,
            headers: vec![ProxyHeader::new("x-test", b"ordinary".to_vec())],
            query: Some("page=1".to_string()),
        })
        .await
        .unwrap();
    assert_eq!(
        receiver.recv().await.unwrap(),
        ProxyCredentialResponse::Substituted {
            request_id: 7,
            headers: vec![ProxyHeader::new("x-test", b"ordinary".to_vec())],
            query: Some("page=1".to_string()),
            credential_ref: None,
        }
    );
    drop(sender);
    drop(receiver);
    serving.await.unwrap().unwrap();
}
