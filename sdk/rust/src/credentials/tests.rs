use super::*;
use crate::test_gateway::Server;
use crate::Hypervisor;

#[tokio::test]
async fn injection_preserves_auth_material_storage_and_no_replay_on_refusal() {
    let reference = format!("credential:http:{}", "a".repeat(64));
    let binding_id = "00000000-0000-4000-8000-000000000002";
    let body =
        serde_json::json!({"credential_ref": reference, "storage":"memory", "binding_id":binding_id}).to_string();
    let binding = models::CredentialHttpBinding {
        origin: "https://tickets.example".into(),
        placement: models::HttpCredentialPlacement::Header("authorization".into()),
    };
    let mut server = Server::reply(200, body.as_bytes(), None).await;
    let hv = Hypervisor::new(&server.url, "private-token").unwrap();
    let response = hv
        .credentials()
        .inject(
            binding.clone(),
            "private-injected-key",
            models::CredentialStorage::Memory,
        )
        .await
        .unwrap();
    assert_eq!(response.credential_ref, reference);
    assert_eq!(response.binding_id, binding_id);
    let (parts, bytes) = server.received.recv().await.unwrap();
    assert_eq!(parts.method, "POST");
    assert_eq!(parts.uri, "/credentials/inject");
    assert_eq!(parts.headers["authorization"], "Bearer private-token");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        serde_json::json!({"binding":binding,"value":"private-injected-key","storage":"memory"})
    );
    assert!(server.received.try_recv().is_err());
    let mut refused = Server::reply(503, b"handoff unavailable", None).await;
    let hv = Hypervisor::new(&refused.url, "private-token").unwrap();
    assert!(matches!(
        hv.credentials()
            .inject(binding, "private-injected-key", models::CredentialStorage::Memory)
            .await,
        Err(Error::Http { status: 503, .. })
    ));
    refused.received.recv().await.unwrap();
    assert!(refused.received.try_recv().is_err());
}
