use super::*;
use crate::client::tests::fake_service::FakeService;
use serde_json::json;

#[tokio::test]
async fn absent_local_service_fails_before_waiting_for_gateway_startup() {
    let run_dir = tempfile::tempdir().unwrap();
    let client = GatewayClient::new(run_dir.path().join("service.sock"), false);
    let error = tokio::time::timeout(Duration::from_secs(1), client.get::<serde_json::Value>("/vms/list"))
        .await
        .expect("an absent service must not spend the gateway startup deadline")
        .unwrap_err();
    assert!(format!("{error:#}").contains("cannot connect to service"));
    assert!(!run_dir.path().join("gateway.port").exists());
}

#[tokio::test]
async fn ordinary_requests_use_gateway_auth_and_never_the_service_socket() {
    let service = FakeService::start();
    service.route("GET", "/vms/list", 200, json!({"sandboxes": []}));
    let response: ApiResponse<ListResponse> = service.client.get("/vms/list").await.unwrap();
    assert!(response.into_result().unwrap().sandboxes.is_empty());
    let recorded = service.recorded();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].via_gateway);
}

#[tokio::test]
async fn missing_token_sends_no_vm_request_on_either_transport() {
    let service = FakeService::start();
    std::fs::remove_file(service.socket.parent().unwrap().join("gateway.token")).unwrap();
    let error = service.client.get::<serde_json::Value>("/vms/list").await.unwrap_err();
    assert!(format!("{error:#}").contains("gateway token unavailable"));
    assert!(service.recorded().is_empty());
}

#[tokio::test]
async fn rejected_token_never_falls_back_or_replays_a_mutation() {
    let service = FakeService::start();
    std::fs::write(service.socket.parent().unwrap().join("gateway.token"), "invalid-token").unwrap();
    service.route("POST", "/vms/create", 200, json!({"id": "must-not-create"}));
    let error = service
        .client
        .post::<_, serde_json::Value>("/vms/create", json!({}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("gateway HTTP 401"));
    assert!(!error.to_string().contains("invalid-token"));
    let recorded = service.recorded();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].via_gateway);
}

#[tokio::test]
async fn binary_files_and_encoded_queries_survive_the_sdk_path() {
    let service = FakeService::start();
    service.route("POST", "/vms/vm-1/files/content", 200, json!({"ok": true}));
    let bytes = vec![0, 255, 13, 10];
    service
        .client
        .request_bytes(
            "POST",
            "/vms/vm-1/files/content?path=%2Fspace%20here%2F%25.bin",
            Some(bytes.clone()),
            Some("application/octet-stream"),
        )
        .await
        .unwrap();
    let recorded = service.recorded();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].via_gateway);
    assert_eq!(recorded[0].body, bytes);
    assert_eq!(recorded[0].path, "/vms/vm-1/files/content?path=%2Fspace+here%2F%25.bin");
}

#[tokio::test]
async fn direct_administration_cannot_issue_vm_requests() {
    let service = FakeService::start();
    let admin = ServiceAdminClient::new(service.socket.clone(), false);
    let error = admin.get::<serde_json::Value>("/vms/list").await.unwrap_err();
    assert!(error
        .to_string()
        .contains("restricted to local status/asset administration"));
    assert!(service.recorded().is_empty());
    service.route("GET", "/system/status", 200, json!({"ready": true}));
    assert_eq!(
        admin.get::<serde_json::Value>("/system/status").await.unwrap(),
        json!({"ready": true})
    );
    assert!(!service.recorded()[0].via_gateway);
}

#[tokio::test]
async fn failed_doctor_uses_named_authenticated_local_administration() {
    let service = FakeService::start();
    let route = "/vms/doctor-test/preserve-failure";
    service.route("POST", route, 200, json!({"success": true}));
    let response = service.client.preserve_doctor_failure("doctor-test").await.unwrap();
    assert!(response.success);
    let requests = service.recorded();
    assert_eq!(requests.len(), 1);
    assert!(
        !requests[0].via_gateway,
        "doctor preservation has no public gateway route"
    );
    assert_eq!(requests[0].path, route);
}

#[tokio::test]
async fn doctor_administration_retains_selected_credential_without_operator_fallback() {
    let service = FakeService::start();
    std::fs::write(
        service.socket.parent().unwrap().join("gateway.token"),
        "invalid-selected-token",
    )
    .unwrap();
    service.route(
        "POST",
        "/vms/doctor-test/preserve-failure",
        200,
        json!({"success": true}),
    );
    assert!(service.client.preserve_doctor_failure("doctor-test").await.is_err());
    let requests = service.recorded();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].via_gateway);
    let admin = ServiceAdminClient::new(service.socket.clone(), false);
    assert!(admin
        .request::<(), capsem_api::VmActionResponse>("POST", "/vms/doctor-test/preserve-failure", None)
        .await
        .is_err());
    assert_eq!(service.recorded().len(), 1);
}

#[tokio::test]
async fn remote_gateway_connection_cannot_preserve_a_local_doctor_session() {
    let service = FakeService::start();
    service
        .client
        .connection
        .set(Connection {
            url: "https://remote.example.invalid".into(),
            transport: Transport::new(
                "https://remote.example.invalid",
                "remote-token",
                CallOptions::command_timeout(None),
            )
            .unwrap(),
            local_authorization: None,
        })
        .ok()
        .unwrap();
    let error = service.client.preserve_doctor_failure("doctor-test").await.unwrap_err();
    assert!(error.to_string().contains("requires the selected local gateway"));
    assert!(service.recorded().is_empty());
}

#[tokio::test]
async fn saved_creation_checks_exact_startup_timing_before_gateway_mutation() {
    let environment = capsem_api::environments::EnvironmentRevisionReference {
        environment_id: "00000000-0000-4000-8000-000000000001".into(),
        revision_id: "00000000-0000-4000-8000-000000000002".into(),
    };
    let path = format!(
        "/environments/{}/revisions/{}/readiness",
        environment.environment_id, environment.revision_id
    );
    for outcome in ["verified", "changed", "unavailable", "attached", "ordinary"] {
        let service = FakeService::start();
        let mut returned = environment.clone();
        if outcome == "changed" {
            returned.revision_id = "00000000-0000-4000-8000-000000000009".into();
        }
        service.route(
            "GET",
            &path,
            if outcome == "unavailable" { 403 } else { 200 },
            json!({"environment": returned, "startup_timeout_seconds": u32::MAX}),
        );
        service.route("POST", "/vms/create", 200, json!({"id":"once"}));
        let request = capsem_api::ProvisionRequest {
            environment: (outcome != "ordinary").then(|| environment.clone()),
            attach: outcome == "attached",
            ..Default::default()
        };
        let result = service
            .client
            .post::<_, serde_json::Value>("/vms/create", &request)
            .await;
        let allowed = matches!(outcome, "verified" | "attached" | "ordinary");
        assert_eq!(result.is_ok(), allowed, "{outcome}");
        let recorded = service.recorded();
        assert!(recorded.iter().all(|request| request.via_gateway));
        if matches!(outcome, "attached" | "ordinary") {
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].path, "/vms/create");
        } else {
            assert_eq!(recorded[0].path, path);
            assert_eq!(recorded.len(), if allowed { 2 } else { 1 });
            if allowed {
                assert_eq!(recorded[1].path, "/vms/create");
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&recorded[1].body).unwrap()["environment"],
                    json!(environment)
                );
            }
        }
    }
}

#[tokio::test]
async fn lifecycle_requests_carry_the_original_gateway_selection() {
    let selection = json!({
        "id": "vm-1", "generation": "00000000-0000-4000-8000-000000000003",
        "running": false, "environment": null,
    });
    for (path, metadata, input, field) in [
        (
            "/vms/vm-1/start",
            "/vms/vm-1/readiness?intent=start",
            json!({}),
            "expected",
        ),
        (
            "/vms/vm-1/resume",
            "/vms/vm-1/readiness?intent=start",
            json!({}),
            "expected",
        ),
        (
            "/vms/vm-1/fork",
            "/vms/vm-1/readiness?intent=fork",
            json!({"name":"copy"}),
            "expected",
        ),
        (
            "/vms/create",
            "/vms/source-name/readiness?intent=clone",
            json!({"from":"source-name"}),
            "expected_source",
        ),
    ] {
        let service = FakeService::start();
        service
            .route(
                "GET",
                metadata.split_once('?').unwrap().0,
                200,
                json!({"selection":selection,"startup_timeout_seconds":0}),
            )
            .route("POST", path, 200, json!({"id":"vm-1"}));
        service.client.post::<_, serde_json::Value>(path, input).await.unwrap();
        let calls = service.recorded();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|request| request.via_gateway));
        assert_eq!(calls[0].path, metadata);
        assert_eq!(calls[1].path, path);
        assert_eq!(calls[1].json()[field], selection);
    }
}
