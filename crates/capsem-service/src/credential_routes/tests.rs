use super::*;
use crate::tests::OperatorRequestExt;
use crate::tests::{make_test_state, EnvVarGuard, SETTINGS_ENV_LOCK};
use axum::body::Body;

#[tokio::test]
async fn registration_requires_an_explicit_origin_and_placement() {
    let _lock = SETTINGS_ENV_LOCK.lock().await;
    let fixture = tempfile::tempdir().unwrap();
    let _env = EnvVarGuard::set("CAPSEM_CREDENTIAL_STORE_PATH", fixture.path().join("store.json"));
    CredentialStore::global().clear_for_test();
    let app = build_service_router(make_test_state());
    let response = app
        .operator_request(
            axum::http::Request::post("/credentials/inject")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"provider":"openai","value":"fixture-material","storage":"file"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("fixture-material"));
    assert_eq!(std::fs::read_dir(fixture.path()).unwrap().count(), 0);
    CredentialStore::global().clear_for_test();
}

#[tokio::test]
async fn operator_registers_rotates_and_revokes_an_unlisted_https_service() {
    let _lock = SETTINGS_ENV_LOCK.lock().await;
    CredentialStore::global().clear_for_test();
    let app = build_service_router(make_test_state());
    let response = app
        .clone()
        .operator_request(
            axum::http::Request::builder()
                .method("POST")
                .uri("/credentials/inject")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"binding":{"origin":"https://tickets.example","placement":{"kind":"header","name":"authorization"}},"value":"local-fixture-credential","storage":"memory"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    let result: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let binding_id = uuid::Uuid::parse_str(result["binding_id"].as_str().unwrap()).unwrap();
    let reference = result["credential_ref"].as_str().unwrap();
    assert!(capsem_proto::credential_reference::is_http_credential_reference(
        reference
    ));
    assert_eq!(result["storage"], "memory");
    assert!(!String::from_utf8_lossy(&body).contains("local-fixture-credential"));
    let response = app
        .clone()
        .operator_request(axum::http::Request::get("/credentials").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let inventory = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&inventory).unwrap(),
        serde_json::json!({"bindings": [{
            "binding_id": binding_id,
            "binding": {
                "origin": "https://tickets.example",
                "placement": {"kind": "header", "name": "authorization"},
            },
        }]}),
    );
    let response = app
        .clone()
        .operator_request(
            axum::http::Request::post(format!("/credentials/{binding_id}/rotate"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"value":"rotated-fixture-credential"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("rotated-fixture-credential"));
    let store = CredentialStore::global();
    let destination = reqwest::Url::parse("https://tickets.example").unwrap();
    let placement = capsem_api::HttpCredentialPlacement::Header("authorization".into());
    assert_eq!(
        store
            .resolve_http(&[binding_id], reference, &destination, &placement)
            .unwrap()
            .unwrap()
            .as_str(),
        "rotated-fixture-credential"
    );

    for _ in 0..2 {
        let response = app
            .clone()
            .operator_request(
                axum::http::Request::delete(format!("/credentials/{binding_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(store
            .resolve_http(&[binding_id], reference, &destination, &placement)
            .unwrap()
            .is_none());
    }
    CredentialStore::global().clear_for_test();
}

#[tokio::test]
async fn injection_route_file_and_memory_return_only_references_and_invalid_input_is_redacted() {
    let _lock = SETTINGS_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.json");
    let _env = EnvVarGuard::set("CAPSEM_CREDENTIAL_STORE_PATH", &path);
    CredentialStore::global().clear_for_test();
    let app = build_service_router(make_test_state());
    for (storage, value) in [("memory", "private-memory-token"), ("file", "private-file-token")] {
        let response = app
            .clone()
            .operator_request(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/credentials/inject")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"binding":{{"origin":"https://tickets.example","placement":{{"kind":"header","name":"authorization"}}}},"value":"{value}","storage":"{storage}"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["storage"], storage);
        assert!(capsem_proto::credential_reference::is_http_credential_reference(
            json["credential_ref"].as_str().unwrap(),
        ));
        assert!(uuid::Uuid::parse_str(json["binding_id"].as_str().unwrap()).is_ok());
        assert!(!String::from_utf8_lossy(&body).contains(value));
        if storage == "memory" {
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }
    let contents = std::fs::read_to_string(path.with_extension("http.json")).unwrap();
    assert!(contents.contains("private-file-token"));
    assert!(!contents.contains("private-memory-token"));
    let inventory = app
        .clone()
        .operator_request(axum::http::Request::get("/credentials").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(inventory.status(), StatusCode::OK);
    let body = axum::body::to_bytes(inventory.into_body(), 4096).await.unwrap();
    let inventory: api::CredentialInventoryResponse = serde_json::from_slice(&body).unwrap();
    assert_eq!(inventory.bindings.len(), 2);
    assert_ne!(inventory.bindings[0].binding_id, inventory.bindings[1].binding_id);
    assert!(!String::from_utf8_lossy(&body).contains("private-"));
    assert!(!String::from_utf8_lossy(&body).contains("credential:http:"));
    let bad = r#"{"binding":{"origin":"https://tickets.example","placement":{"kind":"private-secret-invalid-slot","name":"authorization"}},"value":"private-secret-value"}"#;
    let response = app
        .operator_request(
            axum::http::Request::builder()
                .method("POST")
                .uri("/credentials/inject")
                .header("content-type", "application/json")
                .body(Body::from(bad))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("private-secret"));
    CredentialStore::global().clear_for_test();
}
