use super::*;
use crate::test_gateway::Server;
use crate::Hypervisor;
use axum::body::Body;
use axum::http::Response;
use serde_json::json;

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
    assert!(matches!(
        hv.credentials()
            .inject(binding.clone(), "", models::CredentialStorage::Memory)
            .await,
        Err(Error::InvalidInput(_))
    ));
    assert!(server.received.try_recv().is_err());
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

#[tokio::test]
async fn credential_inventory_and_login_use_authenticated_sandbox_routes() {
    let binding = models::CredentialHttpBinding {
        origin: "https://issues.example".into(),
        placement: models::HttpCredentialPlacement::Query("key".into()),
    };
    let binding_id = "00000000-0000-4000-8000-000000000002";
    let login_id = "00000000-0000-4000-8000-000000000003";
    let inventory = json!({"bindings": [{"binding_id": binding_id, "binding": binding} ]});
    let mut server = Server::respond(move |parts| {
        let body = match (parts.method.as_str(), parts.uri.path()) {
            ("GET", "/credentials" | "/vms/sandbox/credentials") => inventory.clone(),
            ("POST", "/vms/sandbox/credentials/login") => {
                json!({"login_id": login_id, "ticket": "a".repeat(64), "expires_in_seconds": 300})
            }
            ("GET", "/vms/sandbox/credentials/login") => json!({"kind": "pending", "login_id": login_id}),
            _ => panic!("unexpected request: {} {}", parts.method, parts.uri),
        };
        Response::new(Body::from(body.to_string()))
    })
    .await;
    let hv = Hypervisor::new(&server.url, "private-token").unwrap();
    let credentials = hv.credentials();
    let operator = credentials.list().await.unwrap();
    assert_eq!(operator.bindings[0].binding, binding);
    assert_eq!(operator.bindings[0].binding_id, binding_id);
    assert_eq!(credentials.list_for_vm("sandbox").await.unwrap(), operator);
    let login = credentials
        .begin_login("sandbox", binding.clone(), models::CredentialStorage::Memory)
        .await
        .unwrap();
    assert_eq!(login.login_id, login_id);
    assert_eq!(login.ticket.as_str(), "a".repeat(64));
    assert!(matches!(
        credentials.login_status("sandbox").await.unwrap(),
        models::CredentialLoginStatus::Pending { login_id: id } if id == login_id
    ));
    for (method, path, body) in [
        ("GET", "/credentials", None),
        ("GET", "/vms/sandbox/credentials", None),
        (
            "POST",
            "/vms/sandbox/credentials/login",
            Some(json!({"binding": binding, "storage": "memory"})),
        ),
        ("GET", "/vms/sandbox/credentials/login", None),
    ] {
        let (parts, bytes) = server.received.recv().await.unwrap();
        assert_eq!(parts.method.as_str(), method);
        assert_eq!(parts.uri.to_string(), path);
        assert_eq!(parts.headers["authorization"], "Bearer private-token");
        match body {
            Some(body) => assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(), body),
            None => assert!(bytes.is_empty()),
        }
    }
    assert!(server.received.try_recv().is_err());
}

#[tokio::test]
async fn requesting_access_by_id_or_origin_sends_only_the_requested_binding() {
    let binding = models::CredentialHttpBinding {
        origin: "https://issues.example".into(),
        placement: models::HttpCredentialPlacement::Header("authorization".into()),
    };
    let binding_id = "00000000-0000-4000-8000-000000000002";
    let credential_ref = format!("credential:http:{}", "b".repeat(64));
    let reply = json!({"kind": "granted", "binding": binding, "credential_ref": credential_ref}).to_string();
    let mut server = Server::reply(200, reply.as_bytes(), None).await;
    let hv = Hypervisor::new(&server.url, "private-token").unwrap();
    let credentials = hv.credentials();
    let by_id = credentials.request_access("sandbox", binding_id).await.unwrap();
    let by_origin = credentials.request_access_to("sandbox", binding.clone()).await.unwrap();
    assert_eq!(by_id, by_origin);
    assert!(matches!(
        by_origin,
        models::CredentialAccessResponse::Granted { credential_ref: granted, binding: granted_binding }
            if granted == credential_ref && granted_binding == binding
    ));
    for payload in [json!({"binding_id": binding_id}), json!({"binding": binding})] {
        let (parts, bytes) = server.received.recv().await.unwrap();
        assert_eq!(parts.method, "POST");
        assert_eq!(parts.uri, "/vms/sandbox/credentials/request");
        assert_eq!(parts.headers["authorization"], "Bearer private-token");
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(), payload);
    }
    assert!(server.received.try_recv().is_err());
}
