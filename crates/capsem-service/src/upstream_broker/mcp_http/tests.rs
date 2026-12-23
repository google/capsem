use super::*;
use crate::instance::WorkerAuthority;
use capsem_core::net::policy_config::{ActivePolicyFile, SettingsFile};
use capsem_mcp_transport::http_transport::BrokerHttpClient;
use capsem_proto::mcp::{McpAuthConfig, McpAuthKind};
use std::collections::HashMap;
use std::sync::Mutex;

struct Upstream {
    url: String,
    requests: Arc<Mutex<Vec<(Method, HeaderMap)>>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Upstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn upstream() -> Upstream {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = requests.clone();
    let router = axum::Router::new().route(
        "/mcp",
        axum::routing::any(move |request: Request<Body>| {
            let captured = captured.clone();
            async move {
                let (parts, body) = request.into_parts();
                // Wait for the upload before replying, as an upstream consuming the request would.
                body.collect().await.expect("complete upstream request body");
                captured.lock().unwrap().push((parts.method, parts.headers));
                let mut response = Response::new(Body::from("upstream-response"));
                response.headers_mut().insert(
                    MCP_ADMISSION_HEADER,
                    HeaderValue::from_static("forged upstream admission"),
                );
                response
            }
        }),
    );
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Upstream { url, requests, task }
}

fn configured_policy(url: &str, credential_ref: Option<String>) -> Arc<BrokerPolicy> {
    let mut active =
        ActivePolicyFile::from_settings_and_corp(&SettingsFile::default(), &SettingsFile::default()).unwrap();
    active.mcp = Some(capsem_config::mcp::McpConfig {
        servers: vec![capsem_config::mcp::McpManualServer {
            name: "assigned".into(),
            url: url.into(),
            headers: HashMap::new(),
            enabled: true,
            auth: credential_ref.map(|credential_ref| McpAuthConfig {
                kind: McpAuthKind::Bearer,
                credential_ref,
            }),
        }],
        ..Default::default()
    });
    BrokerPolicy::new("test-policy".into(), Arc::new(active.compile_runtime().unwrap()))
}

async fn capability(
    policy: Arc<BrokerPolicy>,
    role: McpHttpRole,
) -> (
    BrokerHttpClient,
    watch::Sender<Arc<BrokerPolicy>>,
    WorkerAuthority,
    tokio::task::JoinHandle<()>,
) {
    let (coordinator, worker) = UnixStream::pair().unwrap();
    let (publisher, updates) = watch::channel(policy);
    let authority = WorkerAuthority::default();
    let task = tokio::spawn(serve(coordinator, role, updates, authority.grant()));
    (
        BrokerHttpClient::connect(worker, HTTP_TIMEOUT).await.unwrap(),
        publisher,
        authority,
        task,
    )
}

fn remote_request(method: Method, url: &str) -> reqwest::Request {
    reqwest::Client::new()
        .request(method, url)
        .header(MCP_SERVER_HEADER, "assigned")
        .build()
        .unwrap()
}

#[tokio::test]
async fn environment_mcp_broker_requires_http_policy_and_the_exact_enabled_endpoint() {
    use capsem_config::environment::{EnvironmentMcpPermissions, EnvironmentSpecification};
    use capsem_core::environment::EnvironmentPolicyInputs;
    let upstream = upstream().await;
    let boot: EnvironmentSpecification = toml::from_str(&format!(
        "name='mcp-test'\n[mcps.servers.assigned]\nkind='remote'\nurl='{}'\n[mcps.servers.assigned.headers]\nX-Workspace='approved'",
        upstream.url,
    )).unwrap();
    let request = || {
        let mut request = remote_request(Method::POST, &upstream.url);
        request
            .headers_mut()
            .insert("x-workspace", HeaderValue::from_static("caller-value"));
        request
    };
    let policy = |boot, live, corporate| {
        let active =
            ActivePolicyFile::from_environment(&EnvironmentPolicyInputs::new(boot, live, corporate), None).unwrap();
        BrokerPolicy::new("environment".into(), Arc::new(active.compile_runtime().unwrap()))
    };
    let corporate = SettingsFile::default();
    let (client, publisher, authority, task) =
        capability(policy(&boot, &boot, &corporate), McpHttpRole::Aggregator).await;
    assert_eq!(client.execute(request()).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(upstream.requests.lock().unwrap().is_empty());
    let mut boot = boot.clone();
    boot.access.custom.insert(
        "local-fixture".into(),
        toml::from_str("name='Allow local fixture'\naction='allow'\nmatch='http.host == \"127.0.0.1\"'").unwrap(),
    );
    publisher.send(policy(&boot, &boot, &corporate)).unwrap();
    assert_eq!(client.execute(request()).await.unwrap().status(), StatusCode::OK);
    assert_eq!(upstream.requests.lock().unwrap()[0].1["x-workspace"], "approved");
    assert_eq!(
        client
            .execute(remote_request(
                Method::POST,
                &format!("{}?unexpected=true", upstream.url)
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN,
    );
    let corporate_block =
        toml::from_str("[corp.rules.remote]\nname='block-fixture'\naction='block'\nmatch='http.host == \"127.0.0.1\"'")
            .unwrap();
    publisher.send(policy(&boot, &boot, &corporate_block)).unwrap();
    assert_eq!(client.execute(request()).await.unwrap().status(), StatusCode::FORBIDDEN);
    let mut live = boot.clone();
    live.mcps.permissions.insert(
        "assigned".into(),
        EnvironmentMcpPermissions {
            enabled: false,
            ..Default::default()
        },
    );
    publisher.send(policy(&boot, &live, &corporate)).unwrap();
    assert_eq!(client.execute(request()).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    authority.revoke();
    task.await.unwrap();
}

#[tokio::test]
async fn configured_capability_owns_destination_and_credentials_and_retires_independently() {
    let _lock = crate::tests::SETTINGS_ENV_LOCK.lock().await;
    let first = upstream().await;
    let second = upstream().await;
    let store = capsem_credentials::CredentialStore::global();
    store.clear_for_test();
    let first_ref = store
        .inject(
            capsem_credentials::CredentialProvider::Mcp,
            "native-mcp-broker-first",
            capsem_credentials::CredentialPersistence::Memory,
        )
        .unwrap();
    let second_ref = store
        .inject(
            capsem_credentials::CredentialProvider::Mcp,
            "native-mcp-broker-second",
            capsem_credentials::CredentialPersistence::Memory,
        )
        .unwrap();
    let (client, _publisher, authority, task) =
        capability(configured_policy(&first.url, Some(first_ref)), McpHttpRole::Aggregator).await;
    let (other, _other_publisher, other_authority, other_task) = capability(
        configured_policy(&second.url, Some(second_ref)),
        McpHttpRole::Aggregator,
    )
    .await;
    let mut request = remote_request(Method::POST, &first.url);
    request.headers_mut().insert(
        http::header::AUTHORIZATION,
        HeaderValue::from_static("Bearer untrusted-worker-token"),
    );
    let response = client.execute(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key(MCP_ADMISSION_HEADER));
    assert_eq!(response.text().await.unwrap(), "upstream-response");
    assert_eq!(
        first.requests.lock().unwrap()[0].1[http::header::AUTHORIZATION],
        "Bearer native-mcp-broker-first"
    );
    for (method, url) in [
        (Method::POST, second.url.clone()),
        (Method::POST, format!("{}?unapproved=true", first.url)),
        (Method::PUT, first.url.clone()),
    ] {
        assert_eq!(
            client.execute(remote_request(method, &url)).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(first.requests.lock().unwrap().len(), 1);
    assert!(second.requests.lock().unwrap().is_empty());
    authority.revoke();
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    assert!(client.execute(remote_request(Method::POST, &first.url)).await.is_err());
    assert_eq!(
        other
            .execute(remote_request(Method::POST, &second.url))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        second.requests.lock().unwrap()[0].1[http::header::AUTHORIZATION],
        "Bearer native-mcp-broker-second"
    );
    other_authority.revoke();
    other_task.await.unwrap();
    store.clear_for_test();
}

#[tokio::test]
async fn builtin_admission_uses_current_policy_and_replaces_upstream_metadata() {
    let upstream = upstream().await;
    let mut active =
        ActivePolicyFile::from_settings_and_corp(&SettingsFile::default(), &SettingsFile::default()).unwrap();
    active.user_rules = capsem_core::net::policy_config::SecurityRuleProfile::parse_toml(
        r#"
        [profiles.rules.allow_local]
        name = "allow_local"
        action = "allow"
        match = 'http.host == "127.0.0.1"'
    "#,
    )
    .unwrap();
    let allowed = BrokerPolicy::new("allowed".into(), Arc::new(active.compile_runtime().unwrap()));
    let (client, publisher, authority, task) = capability(allowed.clone(), McpHttpRole::Builtin).await;
    let response = client
        .execute(reqwest::Client::new().get(&upstream.url).build().unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(matches!(
        serde_json::from_slice::<McpHttpAdmission>(response.headers()[MCP_ADMISSION_HEADER].as_bytes()).unwrap(),
        McpHttpAdmission::Allowed { rule_id: Some(_), .. }
    ));
    let blocked = configured_policy(&upstream.url, None);
    publisher.send_replace(blocked);
    let response = client
        .execute(reqwest::Client::new().get(&upstream.url).build().unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(matches!(
        serde_json::from_slice::<McpHttpAdmission>(response.headers()[MCP_ADMISSION_HEADER].as_bytes()).unwrap(),
        McpHttpAdmission::Denied { .. }
    ));
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    publisher.send_replace(allowed);
    assert_eq!(
        client
            .execute(reqwest::Client::new().get(&upstream.url).build().unwrap())
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    authority.revoke();
    task.await.unwrap();
}

/// Both roles that judge an address send the judged host: a root dot in the
/// URL once missed the DNS pin and had the name looked up again.
#[tokio::test]
async fn a_trailing_dot_is_sent_as_the_host_that_was_judged() {
    use capsem_config::environment::EnvironmentSpecification;
    use capsem_core::environment::EnvironmentPolicyInputs;
    let upstream = upstream().await;
    let port = upstream.url.parse::<reqwest::Url>().unwrap().port().unwrap();
    let dotted = format!("http://localhost.:{port}/mcp");
    let environment: EnvironmentSpecification = toml::from_str(&format!(
        "name='dotted'\n[mcps.servers.assigned]\nkind='remote'\nurl='{dotted}'\n[access.custom.local]\nname='Allow local fixture'\naction='allow'\nmatch='http.host == \"localhost\"'",
    ))
    .unwrap();
    let corporate = SettingsFile::default();
    let active = ActivePolicyFile::from_environment(
        &EnvironmentPolicyInputs::new(&environment, &environment, &corporate),
        None,
    )
    .unwrap();
    let policy = BrokerPolicy::new("dotted".into(), Arc::new(active.compile_runtime().unwrap()));
    for (role, method) in [
        (McpHttpRole::Aggregator, Method::POST),
        (McpHttpRole::Builtin, Method::GET),
    ] {
        let (client, _publisher, authority, task) = capability(policy.clone(), role).await;
        let response = client.execute(remote_request(method, &dotted)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{role:?}");
        let sent = upstream.requests.lock().unwrap().pop().unwrap();
        assert_eq!(sent.1[http::header::HOST], format!("localhost:{port}"), "{role:?}");
        authority.revoke();
        task.await.unwrap();
    }
}

#[tokio::test]
async fn event_streams_remain_concurrent_and_cancel_on_drop_policy_change_and_retirement() {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let (started, mut streams) = tokio::sync::mpsc::channel(4);
    let router = axum::Router::new().route(
        "/mcp",
        axum::routing::any(move |request: Request<Body>| {
            let started = started.clone();
            async move {
                if request.method() == Method::POST {
                    return Response::new(Body::from("concurrent-call"));
                }
                let (send, receive) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(2);
                send.send(Ok(bytes::Bytes::from_static(b"data: ready\n\n")))
                    .await
                    .unwrap();
                started.send(send).await.unwrap();
                let stream = futures::stream::unfold(receive, |mut receive| async {
                    receive.recv().await.map(|chunk| (chunk, receive))
                });
                Response::builder()
                    .header(http::header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from_stream(stream))
                    .unwrap()
            }
        }),
    );
    let upstream_task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let policy = configured_policy(&url, None);
    let (client, publisher, authority, task) = capability(policy.clone(), McpHttpRole::Aggregator).await;
    for cancellation in ["drop", "policy", "retirement"] {
        let mut events = client.execute(remote_request(Method::GET, &url)).await.unwrap();
        let upstream = tokio::time::timeout(Duration::from_secs(2), streams.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(events.chunk().await.unwrap().unwrap(), "data: ready\n\n");
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            client.execute(remote_request(Method::POST, &url)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.text().await.unwrap(), "concurrent-call");
        match cancellation {
            "drop" => drop(events),
            "policy" => {
                publisher.send_replace(policy.clone());
                assert!(tokio::time::timeout(Duration::from_secs(2), events.chunk())
                    .await
                    .unwrap()
                    .is_err());
            }
            "retirement" => {
                authority.revoke();
                assert!(tokio::time::timeout(Duration::from_secs(2), events.chunk())
                    .await
                    .unwrap()
                    .is_err());
            }
            _ => unreachable!(),
        }
        tokio::time::timeout(Duration::from_secs(2), upstream.closed())
            .await
            .unwrap();
    }
    task.await.unwrap();
    upstream_task.abort();
    let _ = upstream_task.await;
}

#[tokio::test]
async fn broker_bounds_request_bodies_even_when_the_worker_skips_client_validation() {
    let upstream = upstream().await;
    let (coordinator, worker) = UnixStream::pair().unwrap();
    let (_publisher, updates) = watch::channel(configured_policy(&upstream.url, None));
    let authority = WorkerAuthority::default();
    let task = tokio::spawn(serve(coordinator, McpHttpRole::Aggregator, updates, authority.grant()));
    fd::set_nonblocking(worker.as_fd(), true).unwrap();
    let worker = tokio::net::UnixStream::from_std(worker).unwrap();
    let (mut sender, connection) = hyper::client::conn::http2::handshake::<_, _, http_body_util::Full<bytes::Bytes>>(
        TokioExecutor::new(),
        TokioIo::new(worker),
    )
    .await
    .unwrap();
    let driver = tokio::spawn(connection);
    let request = Request::builder()
        .method(Method::POST)
        .uri(&upstream.url)
        .header(MCP_SERVER_HEADER, "assigned")
        .body(http_body_util::Full::new(bytes::Bytes::from(vec![
            0;
            capsem_proto::MCP_PAYLOAD_MAX_BYTES
                + 1
        ])))
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(2), sender.send_request(request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(upstream.requests.lock().unwrap().is_empty());
    let request = Request::builder()
        .method(Method::POST)
        .uri(&upstream.url)
        .header(MCP_SERVER_HEADER, "assigned")
        .body(http_body_util::Full::new(bytes::Bytes::from(
            vec![0; capsem_proto::MCP_PAYLOAD_MAX_BYTES],
        )))
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(2), sender.send_request(request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    let empty = serde_json::json!({"jsonrpc":"2.0","method":"tools/call","params":{"text":""}});
    let overhead = serde_json::to_vec(&empty).unwrap().len();
    let body = serde_json::to_vec(&serde_json::json!({
        "jsonrpc":"2.0", "method":"tools/call", "id":"\0".repeat(capsem_proto::MCP_REQUEST_ID_MAX_BYTES),
        "params":{"text":"x".repeat(capsem_proto::MCP_PAYLOAD_MAX_BYTES - overhead)}
    }))
    .unwrap();
    let request = Request::builder()
        .method(Method::POST)
        .uri(&upstream.url)
        .header(MCP_SERVER_HEADER, "assigned")
        .body(http_body_util::Full::new(bytes::Bytes::from(body)))
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(2), sender.send_request(request))
        .await
        .unwrap()
        .unwrap();
    let status = response.status();
    let reply = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        status,
        StatusCode::OK,
        "maximum correlation must not shrink usable content: {}",
        String::from_utf8_lossy(&reply)
    );
    assert_eq!(upstream.requests.lock().unwrap().len(), 2);
    authority.revoke();
    task.await.unwrap();
    driver.abort();
    let _ = driver.await;
}

#[tokio::test]
async fn environment_policy_published_bytes_control_the_native_builtin_broker() {
    use capsem_core::environment::EnvironmentPolicyInputs;
    let upstream = upstream().await;
    let directory = tempfile::tempdir().unwrap();
    let boot: capsem_config::environment::EnvironmentSpecification = toml::from_str("name='development'\n[access.custom.loopback]\nname='Loopback'\naction='allow'\nmatch='http.host == \"127.0.0.1\"'").unwrap();
    let publish = |live: &capsem_config::environment::EnvironmentSpecification, corporate: &SettingsFile| {
        let active =
            ActivePolicyFile::from_environment(&EnvironmentPolicyInputs::new(&boot, live, corporate), None).unwrap();
        let published = crate::active_policy::publish_active_policy(directory.path(), &active).unwrap();
        assert_eq!(std::fs::read(&published.path).unwrap(), published.bytes);
        assert_eq!(
            published.digest,
            capsem_core::net::policy_config::active_policy_digest(&published.bytes)
        );
        published.broker_policy()
    };
    let allowed = publish(&boot, &SettingsFile::default());
    let (client, publisher, authority, task) = capability(allowed, McpHttpRole::Builtin).await;
    let request = || reqwest::Client::new().get(&upstream.url).build().unwrap();
    assert_eq!(client.execute(request()).await.unwrap().status(), StatusCode::OK);
    let mut live = boot.clone();
    live.access.custom.get_mut("loopback").unwrap().action = capsem_config::SecurityRuleAction::Block;
    publisher.send_replace(publish(&live, &SettingsFile::default()));
    assert_eq!(client.execute(request()).await.unwrap().status(), StatusCode::FORBIDDEN);
    let corporate: SettingsFile = toml::from_str("[corp.rules.mandatory]\nname='mandatory'\naction='block'\nmatch='http.host == \"127.0.0.1\"'\n[environment_plugins.utf8_guard]\nmode='block'\n[environment_plugins.utf8_guard.options]\ninbound=false\noutbound=true").unwrap();
    publisher.send_replace(publish(&boot, &corporate));
    assert_eq!(client.execute(request()).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    authority.revoke();
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
}
