use super::*;
use crate::tests::{insert_fake_instance_with_session_dir, make_test_state, OperatorRequestExt, SETTINGS_ENV_LOCK};
use axum::body::{to_bytes, Body};
use axum::http::Request;

#[tokio::test]
async fn authorized_login_registers_only_the_exported_value_for_its_selected_binding() {
    let _settings = SETTINGS_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let state = make_test_state();
    let vm = "00000000-0000-4000-8000-000000000007";
    insert_fake_instance_with_session_dir(&state, vm, std::process::id(), dir.path().to_owned());
    let listener = tokio::net::UnixListener::bind(dir.path().join("process.sock")).unwrap();
    let (export, delivered) = tokio::sync::oneshot::channel::<()>();
    let owner = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = stream.into_std().unwrap();
        let stream = tokio::task::spawn_blocking(move || {
            capsem_foundation::ipc_handshake::negotiate_responder(&mut stream, "capsem-process-test", "").unwrap();
            stream
        })
        .await
        .unwrap();
        let (tx, rx) =
            capsem_foundation::ipc_channel::channel_from_std::<ProcessToService, ServiceToProcess>(stream).unwrap();
        let ServiceToProcess::AwaitCredentialLogin { id, ticket } = rx.recv().await.unwrap() else {
            panic!("expected credential login");
        };
        ticket.validate().unwrap();
        tx.send(ProcessToService::CredentialLoginArmed { id, armed: true })
            .await
            .unwrap();
        delivered.await.unwrap();
        let value = serde_json::from_value(serde_json::json!("fixture-login-material")).unwrap();
        tx.send(ProcessToService::CredentialLoginFinished { id, value: Some(value) })
            .await
            .unwrap();
    });

    let path = format!("/vms/{vm}/credentials/login");
    let app = build_service_router(state);
    let start = || {
        Request::post(&path).header("content-type", "application/json").body(Body::from(
        r#"{"binding":{"origin":"https://storage.example:8443","placement":{"kind":"header","name":"authorization"}},"storage":"memory"}"#,
    )).unwrap()
    };
    let get = || Request::get(&path).body(Body::empty()).unwrap();
    let response = app.clone().operator_request(start()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let started: CredentialLoginStarted =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    let second = app.clone().operator_request(start()).await.unwrap();
    assert_eq!(second.status(), StatusCode::CONFLICT);
    let pending = app.clone().operator_request(get()).await.unwrap();
    let status: CredentialLoginStatus =
        serde_json::from_slice(&to_bytes(pending.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(
        status,
        CredentialLoginStatus::Pending {
            login_id: started.login_id.clone()
        }
    );

    export.send(()).unwrap();
    owner.await.unwrap();
    let credential = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let response = app.clone().operator_request(get()).await.unwrap();
            let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("fixture-login-material"));
            match serde_json::from_slice::<CredentialLoginStatus>(&bytes).unwrap() {
                CredentialLoginStatus::Registered { login_id, credential } => {
                    assert_eq!(login_id, started.login_id);
                    break credential;
                }
                CredentialLoginStatus::Failed { .. } => panic!("fixture login failed"),
                CredentialLoginStatus::Pending { .. } => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .unwrap();
    let binding_id = uuid::Uuid::parse_str(&credential.binding_id).unwrap();
    let origin = reqwest::Url::parse("https://storage.example:8443").unwrap();
    let wrong = reqwest::Url::parse("https://storage.example").unwrap();
    let placement = capsem_api::HttpCredentialPlacement::Header("authorization".into());
    let store = CredentialStore::global();
    assert!(store
        .resolve_http(&[], &credential.credential_ref, &origin, &placement)
        .unwrap()
        .is_none());
    assert!(store
        .resolve_http(&[binding_id], &credential.credential_ref, &wrong, &placement)
        .unwrap()
        .is_none());
    assert_eq!(
        store
            .resolve_http(&[binding_id], &credential.credential_ref, &origin, &placement)
            .unwrap()
            .unwrap()
            .as_str(),
        "fixture-login-material"
    );
    assert!(store.revoke_http(binding_id).unwrap());
}
