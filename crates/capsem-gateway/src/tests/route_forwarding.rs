use super::*;

#[tokio::test]
async fn image_inventory_is_authenticated_get_only_and_reaches_service() {
    let (_, state) = health_app("/tmp/capsem-inventory-missing-service.sock");
    let app = service_proxy_routes()
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .with_state(state);
    for (method, token, expected) in [
        ("GET", None, http::StatusCode::UNAUTHORIZED),
        ("GET", Some("Bearer wrong"), http::StatusCode::UNAUTHORIZED),
        ("GET", Some("Bearer test"), http::StatusCode::BAD_GATEWAY),
        ("POST", Some("Bearer test"), http::StatusCode::METHOD_NOT_ALLOWED),
    ] {
        let mut request = http::Request::builder().method(method).uri(format!(
            "/images/dev/inventory?image=ghcr.io%2Fgoogle%2Fcapsem%2Fdev%40sha256%3A{}",
            "a".repeat(64)
        ));
        if let Some(token) = token {
            request = request.header("authorization", token);
        }
        let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), expected, "{method} inventory route");
    }
}

#[tokio::test]
async fn connection_routes_require_gateway_auth_before_service_forwarding() {
    let (_, state) = health_app("/tmp/capsem-credential-route-missing-service.sock");
    let app = service_proxy_routes()
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .with_state(state);
    for (method, path) in [
        ("GET", "/connections"),
        ("POST", "/connections/google/authorize"),
        ("GET", "/connections/authorizations/transaction"),
        ("DELETE", "/connections/authorizations/transaction"),
        ("GET", "/connections/connection"),
        ("DELETE", "/connections/connection"),
        ("GET", "/vms/session/credential-grants"),
        ("POST", "/vms/session/credential-grants"),
        ("DELETE", "/vms/session/credential-grants/grant"),
    ] {
        for token in [None, Some("Bearer wrong"), Some("Bearer test")] {
            let mut request = http::Request::builder().method(method).uri(path);
            if let Some(token) = token {
                request = request.header("authorization", token);
            }
            let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
            let expected = if token == Some("Bearer test") {
                http::StatusCode::BAD_GATEWAY
            } else {
                http::StatusCode::UNAUTHORIZED
            };
            assert_eq!(response.status(), expected, "{method} {path}");
        }
    }
}

fn service_proxy_app(uds_path: &str) -> axum::Router {
    let state = Arc::new(AppState {
        token: "test".into(),
        uds_path: uds_path.into(),
        service_client: ServiceClient::new(std::path::Path::new(uds_path)),
        status_cache: StatusCache::new(),
        auth_failures: AuthFailureTracker::new(),
        events_tx: tokio::sync::broadcast::channel(16).0,
        previews: crate::preview::PreviewState::new(0, 19222),
    });
    service_proxy_routes().with_state(state)
}

#[tokio::test]
async fn gateway_unknown_paths_are_not_forwarded_to_service() {
    let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
    let resp = app
        .oneshot(
            http::Request::builder()
                .uri("/not-a-capsem-api")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), http::StatusCode::NOT_FOUND);
}

/// Retired MCP server mutation routes never reach the service.
#[tokio::test]
async fn gateway_retired_mcp_mutation_routes_are_not_forwarded() {
    let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
    for (method, uri) in [
        ("PUT", "/mcp/servers/local/edit"),
        ("PATCH", "/mcp/servers/local/tools/echo/edit"),
        ("DELETE", "/mcp/servers/local/delete"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(
            resp.status(),
            http::StatusCode::BAD_GATEWAY,
            "{method} {uri} reached the proxy"
        );
        assert!(resp.status().is_client_error(), "{method} {uri}: {}", resp.status());
    }
}

#[tokio::test]
async fn gateway_update_status_route_is_get_only() {
    let app = service_proxy_app("/tmp/capsem-gateway-missing-service.sock");
    let get_resp = app
        .clone()
        .oneshot(
            http::Request::builder()
                .method("GET")
                .uri("/update/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_resp.status(), http::StatusCode::BAD_GATEWAY);

    let post_resp = app
        .oneshot(
            http::Request::builder()
                .method("POST")
                .uri("/update/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(post_resp.status(), http::StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn gateway_update_action_routes_are_post_only() {
    for uri in ["/update/check", "/update/apply", "/restart"] {
        let app = service_proxy_app("/tmp/capsem-gateway-missing-service.sock");
        let post_resp = app
            .clone()
            .oneshot(
                http::Request::builder()
                    .method("POST")
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_resp.status(), http::StatusCode::BAD_GATEWAY, "{uri}");

        let get_resp = app
            .oneshot(
                http::Request::builder()
                    .method("GET")
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_resp.status(), http::StatusCode::METHOD_NOT_ALLOWED, "{uri}");
    }
}

#[tokio::test]
async fn gateway_fake_vm_mutation_routes_are_not_forwarded() {
    let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
    for (method, uri) in [
        ("PATCH", "/vms/test-vm/edit"),
        ("POST", "/vms/test-vm/restart"),
        ("POST", "/vms/test-vm/reload-profile"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn gateway_security_routes_are_explicitly_forwarded() {
    for (method, uri) in [
        ("GET", "/vms/test-vm/security/latest"),
        ("GET", "/vms/test-vm/security/status"),
        ("GET", "/vms/test-vm/detection/latest"),
        ("GET", "/vms/test-vm/detection/status"),
        ("GET", "/vms/test-vm/enforcement/latest"),
        ("GET", "/vms/test-vm/enforcement/status"),
        ("GET", "/security/latest"),
        ("GET", "/security/status"),
        ("GET", "/enforcement/latest"),
        ("GET", "/enforcement/status"),
        ("GET", "/detection/latest"),
        ("GET", "/detection/status"),
        ("GET", "/update/status"),
        ("POST", "/update/check"),
        ("POST", "/update/apply"),
        ("GET", "/images"),
        ("GET", "/images?refresh=true"),
        ("POST", "/images/pull"),
        ("POST", "/vms/create"),
        ("GET", "/networks"),
        ("POST", "/networks"),
        ("GET", "/networks/net-1"),
        ("DELETE", "/networks/net-1"),
        ("GET", "/networks/net-1/logs?limit=10"),
        ("PUT", "/networks/net-1/members/test-vm"),
        ("DELETE", "/networks/net-1/members/test-vm"),
        ("GET", "/vms/list"),
        ("GET", "/vms/test-vm/info"),
        ("GET", "/vms/test-vm/status"),
        ("GET", "/vms/test-vm/logs"),
        ("POST", "/vms/test-vm/exec"),
        ("GET", "/vms/test-vm/credentials"),
        ("POST", "/vms/test-vm/credentials/request"),
        ("POST", "/vms/test-vm/credentials/login"),
        ("GET", "/vms/test-vm/credentials/login"),
        ("GET", "/vms/test-vm/files/list"),
        ("GET", "/vms/test-vm/files/content?path=/root/a.txt"),
        ("POST", "/vms/test-vm/files/content?path=/root/a.txt"),
        ("GET", "/vms/test-vm/history"),
        ("GET", "/vms/test-vm/history/processes"),
        ("GET", "/vms/test-vm/history/counts"),
        ("GET", "/vms/test-vm/history/transcript"),
        ("GET", "/vms/test-vm/stats/detail"),
        ("GET", "/vms/test-vm/stats/summary"),
        ("GET", "/vms/test-vm/timeline"),
        ("POST", "/vms/test-vm/stop"),
        ("POST", "/vms/test-vm/pause"),
        ("DELETE", "/vms/test-vm/delete"),
        ("POST", "/vms/test-vm/start"),
        ("POST", "/vms/test-vm/resume"),
        ("POST", "/vms/test-vm/save"),
        ("GET", "/vms/test-vm/save/status"),
        ("GET", "/vms/test-vm/fork/status"),
        ("POST", "/vms/test-vm/fork"),
        ("GET", "/assets/status"),
        ("POST", "/assets/ensure"),
        ("GET", "/plugins/list"),
        ("GET", "/environments/00000000-0000-4000-8000-000000000001/info"),
        ("POST", "/environments/create"),
        ("POST", "/credentials/inject"),
        ("GET", "/credentials"),
        ("POST", "/credentials/test-binding/rotate"),
        ("DELETE", "/credentials/test-binding"),
        ("GET", "/plugins/dummy_pre_eicar/info"),
        ("PATCH", "/plugins/dummy_pre_eicar/edit"),
        ("GET", "/plugins/credential_broker/credentials/info"),
        ("POST", "/plugins/credential_broker/credentials/reload"),
        ("GET", "/vms/test-vm/mcps"),
        ("GET", "/vms/test-vm/mcps/local/tools"),
        ("POST", "/vms/test-vm/mcps/local/refresh"),
        ("POST", "/vms/test-vm/mcps/local/tools/echo/call"),
        ("PUT", "/corp/edit"),
        ("GET", "/settings/info"),
        ("PATCH", "/settings/edit"),
        ("GET", "/corp/info"),
        ("POST", "/corp/validate"),
        ("POST", "/corp/reload"),
    ] {
        let app = service_proxy_app("/tmp/capsem-gateway-missing-service.sock");
        let resp = app
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::BAD_GATEWAY, "{method} {uri}");
    }
}

#[tokio::test]
async fn credential_injection_forwards_exact_authenticated_material_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("credential.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let received = calls.clone();
    let body = r#"{"binding":{"origin":"https://tickets.example","placement":{"kind":"header","name":"authorization"}},"value":"fixture-secret","storage":"memory"}"#;
    let service = axum::Router::new().route(
        "/credentials/inject",
        axum::routing::post(move |request: http::Request<Body>| {
            let received = received.clone();
            async move {
                assert_eq!(request.headers().get("authorization").unwrap(), "Bearer test");
                assert_eq!(axum::body::to_bytes(request.into_body(), 1024).await.unwrap(), body);
                received.fetch_add(1, Ordering::SeqCst);
                (
                    http::StatusCode::SERVICE_UNAVAILABLE,
                    "{\"error\":\"owner unavailable\"}",
                )
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let (_, state) = health_app(socket.to_str().unwrap());
    let app = service_proxy_routes()
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .with_state(state);
    let denied = app
        .clone()
        .oneshot(
            http::Request::builder()
                .method("POST")
                .uri("/credentials/inject")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), http::StatusCode::UNAUTHORIZED);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let response = app
        .clone()
        .oneshot(
            http::Request::builder()
                .method("POST")
                .uri("/credentials/inject")
                .header("authorization", "Bearer test")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 1024).await.unwrap(),
        "{\"error\":\"owner unavailable\"}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let wrong_method = app
        .oneshot(
            http::Request::builder()
                .method("GET")
                .uri("/credentials/inject")
                .header("authorization", "Bearer test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_method.status(), http::StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn gateway_does_not_forward_retired_vm_lifecycle_routes() {
    for (method, uri) in [
        ("POST", "/provision"),
        ("GET", "/list"),
        ("GET", "/info/test-vm"),
        ("POST", "/stop/test-vm"),
        ("GET", "/logs/test-vm"),
        ("POST", "/inspect/test-vm"),
        ("POST", "/exec/test-vm"),
        ("POST", "/write_file/test-vm"),
        ("POST", "/read_file/test-vm"),
        ("GET", "/files/test-vm"),
        ("GET", "/files/test-vm/content?path=/root/a.txt"),
        ("POST", "/files/test-vm/content?path=/root/a.txt"),
        ("GET", "/history/test-vm"),
        ("GET", "/history/test-vm/processes"),
        ("GET", "/history/test-vm/counts"),
        ("GET", "/history/test-vm/transcript"),
        ("GET", "/timeline/test-vm"),
        ("POST", "/suspend/test-vm"),
        ("DELETE", "/delete/test-vm"),
        ("POST", "/resume/test-vm"),
        ("POST", "/persist/test-vm"),
        ("POST", "/fork/test-vm"),
    ] {
        let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
        let resp = app
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn gateway_does_not_forward_retired_plugin_authoring_routes() {
    for (method, uri) in [
        ("GET", "/plugins"),
        ("GET", "/plugins/test-vm"),
        ("GET", "/plugins/test-vm/dummy_pre_eicar"),
        ("POST", "/plugins/test-vm/dummy_pre_eicar"),
        ("GET", "/plugins/global/dummy_pre_eicar"),
        ("POST", "/plugins/global/dummy_pre_eicar"),
    ] {
        let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
        let resp = app
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn gateway_does_not_forward_retired_enforcement_authoring_routes() {
    for (method, uri) in [
        ("POST", "/enforcements/evaluate"),
        ("POST", "/enforcements/rules/eicar_block"),
        ("DELETE", "/enforcements/rules/eicar_block"),
        ("POST", "/enforcements/reload"),
    ] {
        let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
        let resp = app
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn gateway_does_not_forward_retired_ledger_routes() {
    for (method, uri) in [
        ("GET", "/security/test-vm/latest"),
        ("GET", "/security/test-vm/info"),
        ("GET", "/detections/test-vm/latest"),
        ("GET", "/detections/test-vm/info"),
        ("GET", "/enforcements/test-vm/latest"),
        ("GET", "/enforcements/test-vm/info"),
    ] {
        let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
        let resp = app
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn gateway_does_not_forward_retired_corp_config_route() {
    let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
    let resp = app
        .oneshot(
            http::Request::builder()
                .method("POST")
                .uri("/corp-config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), http::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn gateway_does_not_forward_retired_magic_settings_route() {
    for (method, uri) in [("GET", "/settings"), ("POST", "/settings")] {
        let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
        let resp = app
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn gateway_does_not_forward_retired_settings_utility_routes() {
    for (method, uri) in [
        ("GET", "/settings/presets"),
        ("POST", "/settings/presets/high"),
        ("POST", "/settings/lint"),
        ("POST", "/settings/validate-key"),
    ] {
        let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
        let resp = app
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn gateway_does_not_forward_retired_global_reload_route() {
    let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
    let resp = app
        .oneshot(
            http::Request::builder()
                .method("POST")
                .uri("/reload-config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), http::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn gateway_does_not_forward_retired_global_mcp_routes() {
    for (method, uri) in [
        ("GET", "/mcp/info"),
        ("GET", "/mcp/servers/list"),
        ("GET", "/mcp/default/info"),
        ("PATCH", "/mcp/default/edit"),
        ("GET", "/mcp/servers/local/tools/list"),
        ("POST", "/mcp/servers/local/refresh"),
        ("POST", "/mcp/servers/local/tools/echo/call"),
        ("GET", "/mcp/policy"),
        ("GET", "/mcp/servers"),
        ("GET", "/mcp/tools"),
        ("POST", "/mcp/tools/refresh"),
        ("POST", "/mcp/tools/local__echo/approve"),
        ("POST", "/mcp/tools/local__echo/call"),
    ] {
        let app = service_proxy_app("/tmp/capsem-gateway-must-not-connect.sock");
        let resp = app
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn qualified_vm_and_environment_routes_require_authentication_and_forward_the_exact_path() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("readiness.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
    let service = axum::Router::new().fallback(move |request: http::Request<Body>| {
        let sent = sent.clone();
        async move {
            sent.send((request.uri().to_string(), request.headers()["authorization"].clone()))
                .unwrap();
            axum::Json(serde_json::json!({"startup_timeout_seconds": 600}))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let (_, state) = health_app(socket.to_str().unwrap());
    let app = service_proxy_routes()
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::auth_middleware,
        ))
        .with_state(state);
    for path in [
        "/environments/00000000-0000-4000-8000-000000000001/revisions/00000000-0000-4000-8000-000000000002/readiness",
        "/vms/00000000-0000-4000-8000-000000000003/readiness?intent=fork",
        "/vms/00000000-0000-4000-8000-000000000003/mcps",
        "/vms/00000000-0000-4000-8000-000000000003/mcps/fixture/tools",
    ] {
        for (method, bearer, status) in [
            ("GET", None, http::StatusCode::UNAUTHORIZED),
            ("GET", Some("Bearer wrong"), http::StatusCode::UNAUTHORIZED),
            ("POST", Some("Bearer test"), http::StatusCode::METHOD_NOT_ALLOWED),
            ("GET", Some("Bearer test"), http::StatusCode::OK),
        ] {
            let mut request = http::Request::builder().method(method).uri(path);
            if let Some(bearer) = bearer {
                request = request.header("authorization", bearer);
            }
            let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), status, "{method} {path}");
            if status == http::StatusCode::OK {
                let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap()["startup_timeout_seconds"],
                    600
                );
                let (forwarded, authorization) = received.try_recv().unwrap();
                assert_eq!(forwarded, path);
                assert_eq!(authorization, "Bearer test");
            }
            assert!(received.try_recv().is_err());
        }
    }
    server.abort();
    let _ = server.await;
}
