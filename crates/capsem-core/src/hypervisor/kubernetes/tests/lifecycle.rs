use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use futures::{stream, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, oneshot, Notify};

use crate::hypervisor::VmHandle;
use crate::vm::VmState;

use super::super::{KubernetesConfig, KubernetesHypervisor, LABEL_QUARANTINED};
use super::{test_vm_config, SAMPLE_IMAGE};

fn broadcast_bytes_stream(
    rx: broadcast::Receiver<String>,
) -> impl futures::Stream<Item = std::io::Result<Bytes>> + Send + 'static {
    stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(line) => return Some((Ok(Bytes::from(line)), rx)),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
}

pub(super) struct MockKubeState {
    pub(super) expected_namespace: String,
    pub(super) expected_token: String,
    pub(super) next_uid: u64,
    pub(super) fail_pod_create: bool,
    pub(super) indeterminate_pod_create_504: bool,
    pub(super) fail_patch_quarantine: bool,
    pub(super) fail_pod_delete: bool,
    pub(super) redirect_all_gets: bool,
    pub(super) oversized_pod_status: bool,
    pub(super) hang_pod_gets: Option<Duration>,
    pub(super) pod_delete_delay_polls: usize,
    pub(super) transient_get_errors_remaining: usize,
    pub(super) stick_pod_in_terminating: bool,
    pub(super) log_status_override: Option<(StatusCode, String)>,
    pub(super) pod_create_gate: Option<(Arc<Notify>, Arc<Notify>)>,
    pub(super) pod_get_gate: Option<(Arc<Notify>, Arc<Notify>)>,
    pub(super) pods: BTreeMap<String, Value>,
    pub(super) service_accounts: BTreeMap<String, Value>,
    pub(super) network_policies: BTreeMap<String, Value>,
    pub(super) events: Vec<String>,
    pub(super) pod_logs: String,
    pub(super) log_tx: broadcast::Sender<String>,
    pub(super) watch_tx: broadcast::Sender<String>,
    pub(super) watch_enabled: bool,
}

impl Default for MockKubeState {
    fn default() -> Self {
        let (log_tx, _) = broadcast::channel(1024);
        let (watch_tx, _) = broadcast::channel(64);
        Self {
            expected_namespace: "capsem-sandboxes".to_string(),
            expected_token: String::new(),
            next_uid: 1,
            fail_pod_create: false,
            indeterminate_pod_create_504: false,
            fail_patch_quarantine: false,
            fail_pod_delete: false,
            redirect_all_gets: false,
            oversized_pod_status: false,
            hang_pod_gets: None,
            pod_delete_delay_polls: 0,
            transient_get_errors_remaining: 0,
            stick_pod_in_terminating: false,
            log_status_override: None,
            pod_create_gate: None,
            pod_get_gate: None,
            pods: BTreeMap::new(),
            service_accounts: BTreeMap::new(),
            network_policies: BTreeMap::new(),
            events: Vec::new(),
            pod_logs: String::new(),
            log_tx,
            watch_tx,
            watch_enabled: true,
        }
    }
}

impl MockKubeState {
    fn alloc_uid(&mut self, prefix: &str) -> String {
        let id = self.next_uid;
        self.next_uid += 1;
        format!("{prefix}-uid-{id}")
    }
}

fn check_auth_and_ns(st: &Arc<Mutex<MockKubeState>>, headers: &HeaderMap, ns: &str) -> bool {
    let (expected_ns, token) = {
        let guard = st.lock().unwrap();
        (guard.expected_namespace.clone(), guard.expected_token.clone())
    };
    if ns != expected_ns {
        return false;
    }
    let expected = format!("Bearer {token}");
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) == Some(expected.as_str())
}

fn check_delete_uid(existing: &Value, body: &Bytes) -> bool {
    if body.is_empty() {
        return true;
    }
    let Ok(doc) = serde_json::from_slice::<Value>(body) else {
        return true;
    };
    let Some(req_uid) = doc.pointer("/preconditions/uid").and_then(Value::as_str) else {
        return true;
    };
    existing.pointer("/metadata/uid").and_then(Value::as_str) == Some(req_uid)
}

pub(super) struct MockKubeServer {
    pub(super) api_url: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl MockKubeServer {
    pub(super) async fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(mut task) = self.task.take() {
            if tokio::time::timeout(Duration::from_secs(2), &mut task).await.is_err() {
                task.abort();
                let _ = task.await;
            }
        }
    }
}

pub(super) async fn spawn_mock_kube_api(state: Arc<Mutex<MockKubeState>>) -> MockKubeServer {
    let app = Router::new()
        .route(
            "/api/v1/namespaces/{ns}/serviceaccounts",
            post(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 AxumPath(ns): AxumPath<String>,
                 headers: HeaderMap,
                 Json(mut body): Json<Value>| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": "unauthorized\x1b[31m\r\ninjected"})),
                        );
                    }
                    let outcome = {
                        let name = body["metadata"]["name"].as_str().unwrap().to_string();
                        let mut guard = st.lock().unwrap();
                        if guard.service_accounts.contains_key(&name) {
                            Err((StatusCode::CONFLICT, Json(json!({"reason": "AlreadyExists"}))))
                        } else {
                            let uid = guard.alloc_uid("sa");
                            body["metadata"]["uid"] = json!(uid);
                            guard.service_accounts.insert(name.clone(), body.clone());
                            guard.events.push(format!("create:sa:{name}"));
                            drop(guard);
                            Ok(())
                        }
                    };
                    match outcome {
                        Ok(()) => (StatusCode::CREATED, Json(body)),
                        Err(err) => err,
                    }
                },
            ),
        )
        .route(
            "/apis/networking.k8s.io/v1/namespaces/{ns}/networkpolicies",
            post(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 AxumPath(ns): AxumPath<String>,
                 headers: HeaderMap,
                 Json(mut body): Json<Value>| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    let outcome = {
                        let name = body["metadata"]["name"].as_str().unwrap().to_string();
                        let mut guard = st.lock().unwrap();
                        if guard.network_policies.contains_key(&name) {
                            Err((StatusCode::CONFLICT, Json(json!({"reason": "AlreadyExists"}))))
                        } else {
                            let uid = guard.alloc_uid("np");
                            body["metadata"]["uid"] = json!(uid);
                            guard.network_policies.insert(name.clone(), body.clone());
                            guard.events.push(format!("create:netpol:{name}"));
                            drop(guard);
                            Ok(())
                        }
                    };
                    match outcome {
                        Ok(()) => (StatusCode::CREATED, Json(body)),
                        Err(err) => err,
                    }
                },
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/pods",
            post(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 AxumPath(ns): AxumPath<String>,
                 headers: HeaderMap,
                 Json(mut body): Json<Value>| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    let gate = st.lock().unwrap().pod_create_gate.clone();
                    if let Some((entered, release)) = gate {
                        entered.notify_one();
                        release.notified().await;
                    }
                    let outcome = {
                        let name = body["metadata"]["name"].as_str().unwrap().to_string();
                        let mut guard = st.lock().unwrap();
                        if guard.fail_pod_create {
                            Err((
                                StatusCode::BAD_REQUEST,
                                Json(json!({"message": "injected pod validation failure"})),
                            ))
                        } else if guard.pods.contains_key(&name) {
                            Err((StatusCode::CONFLICT, Json(json!({"reason": "AlreadyExists"}))))
                        } else if guard.indeterminate_pod_create_504 {
                            // Persist the Pod on the server, then return 504 Gateway Timeout.
                            let uid = guard.alloc_uid("pod");
                            body["metadata"]["uid"] = json!(uid);
                            body["status"] = json!({"phase": "Running"});
                            guard.pods.insert(name.clone(), body.clone());
                            guard.events.push(format!("create:pod:{name}"));
                            Err((StatusCode::GATEWAY_TIMEOUT, Json(json!({"message": "timeout"}))))
                        } else {
                            let uid = guard.alloc_uid("pod");
                            body["metadata"]["uid"] = json!(uid);
                            body["metadata"]["resourceVersion"] = json!("1");
                            body["status"] = json!({"phase": "Running"});
                            guard.pods.insert(name.clone(), body.clone());
                            guard.events.push(format!("create:pod:{name}"));
                            drop(guard);
                            Ok(())
                        }
                    };
                    match outcome {
                        Ok(()) => (StatusCode::CREATED, Json(body)),
                        Err(err) => err,
                    }
                },
            )
            .get(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 AxumPath(ns): AxumPath<String>,
                 headers: HeaderMap,
                 Query(params): Query<BTreeMap<String, String>>| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    if params.get("watch").map(String::as_str) != Some("true") {
                        let target = params
                            .get("fieldSelector")
                            .and_then(|s| s.strip_prefix("metadata.name="));
                        let (items, rv) = {
                            let mut guard = st.lock().unwrap();
                            guard.events.push(format!("list:pods:{}", target.unwrap_or("*")));
                            let items: Vec<Value> = match target {
                                Some(name) => guard.pods.get(name).cloned().into_iter().collect(),
                                None => guard.pods.values().cloned().collect(),
                            };
                            (items, guard.next_uid.to_string())
                        };
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "apiVersion": "v1",
                                "kind": "PodList",
                                "metadata": { "resourceVersion": rv },
                                "items": items
                            })),
                        )
                            .into_response();
                    }
                    let (enabled, rx) = {
                        let guard = st.lock().unwrap();
                        (guard.watch_enabled, guard.watch_tx.subscribe())
                    };
                    if !enabled {
                        return StatusCode::NOT_FOUND.into_response();
                    }
                    let stream = broadcast_bytes_stream(rx);
                    (StatusCode::OK, Body::from_stream(stream)).into_response()
                },
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/pods/{name}",
            get(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((ns, name)): AxumPath<(String, String)>| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"}))).into_response();
                    }
                    let (hang, gate, gated_snapshot) = {
                        let guard = st.lock().unwrap();
                        (
                            guard.hang_pod_gets,
                            guard.pod_get_gate.clone(),
                            guard.pod_get_gate.is_some().then(|| guard.pods.get(&name).cloned()),
                        )
                    };
                    if let Some((entered, release)) = gate {
                        entered.notify_one();
                        release.notified().await;
                        if let Some(snap) = gated_snapshot {
                            return match snap {
                                Some(pod) => (StatusCode::OK, Json(pod)).into_response(),
                                None => (StatusCode::NOT_FOUND, Json(json!({"status": "Failure"}))).into_response(),
                            };
                        }
                    }
                    if let Some(delay) = hang {
                        tokio::time::sleep(delay).await;
                    }
                    let mut guard = st.lock().unwrap();
                    guard.events.push(format!("get:pod:{name}"));
                    if guard.redirect_all_gets {
                        return (StatusCode::FOUND, [(header::LOCATION, "http://169.254.169.254/")]).into_response();
                    }
                    if guard.transient_get_errors_remaining > 0 {
                        guard.transient_get_errors_remaining -= 1;
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({"message": "temporary apiserver overload"})),
                        )
                            .into_response();
                    }
                    if guard.oversized_pod_status {
                        let huge = "a".repeat(300 * 1024);
                        return (StatusCode::OK, Json(json!({"status": {"message": huge}}))).into_response();
                    }
                    let is_terminating = guard
                        .pods
                        .get(&name)
                        .and_then(|p| p.pointer("/metadata/deletionTimestamp"))
                        .is_some();
                    if is_terminating && !guard.stick_pod_in_terminating {
                        if guard.pod_delete_delay_polls > 0 {
                            guard.pod_delete_delay_polls -= 1;
                        } else {
                            guard.pods.remove(&name);
                            guard.events.push(format!("gone:pod:{name}"));
                        }
                    }
                    match guard.pods.get(&name).cloned() {
                        Some(pod) => (StatusCode::OK, Json(pod)).into_response(),
                        None => (StatusCode::NOT_FOUND, Json(json!({"status": "Failure"}))).into_response(),
                    }
                },
            )
            .patch(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((ns, name)): AxumPath<(String, String)>,
                 Json(patch_doc): Json<Value>| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    let ct = headers
                        .get(header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if !ct.starts_with("application/merge-patch+json") {
                        return (
                            StatusCode::UNSUPPORTED_MEDIA_TYPE,
                            Json(json!({"error": "expected merge-patch+json"})),
                        );
                    }
                    let mut guard = st.lock().unwrap();
                    if guard.fail_patch_quarantine {
                        return (StatusCode::FORBIDDEN, Json(json!({"reason": "Forbidden"})));
                    }
                    let Some(pod) = guard.pods.get_mut(&name) else {
                        return (StatusCode::NOT_FOUND, Json(json!({"status": "Failure"})));
                    };
                    if let Some(req_uid) = patch_doc.pointer("/metadata/uid").and_then(Value::as_str) {
                        if pod.pointer("/metadata/uid").and_then(Value::as_str) != Some(req_uid) {
                            return (
                                StatusCode::UNPROCESSABLE_ENTITY,
                                Json(json!({"message": "metadata.uid is immutable"})),
                            );
                        }
                    }
                    if let Some(q) = patch_doc.pointer("/metadata/labels/capsem.dev~1quarantined") {
                        pod["metadata"]["labels"][LABEL_QUARANTINED] = q.clone();
                    }
                    let updated = pod.clone();
                    guard.events.push(format!("patch:quarantine:{name}"));
                    drop(guard);
                    (StatusCode::OK, Json(updated))
                },
            )
            .delete(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((ns, name)): AxumPath<(String, String)>,
                 body: Bytes| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    let mut guard = st.lock().unwrap();
                    guard.events.push(format!("delete-attempt:pod:{name}"));
                    if guard.fail_pod_delete {
                        return (StatusCode::FORBIDDEN, Json(json!({"reason": "Forbidden"})));
                    }
                    let Some(existing) = guard.pods.get(&name).cloned() else {
                        return (StatusCode::NOT_FOUND, Json(json!({"status": "Failure"})));
                    };
                    if !check_delete_uid(&existing, &body) {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({"message": "UID precondition failed"})),
                        );
                    }
                    guard.events.push(format!("delete:pod:{name}"));
                    if guard.stick_pod_in_terminating || guard.pod_delete_delay_polls > 0 {
                        if let Some(pod) = guard.pods.get_mut(&name) {
                            pod["metadata"]["deletionTimestamp"] = json!("2026-12-13T23:55:00Z");
                        }
                    } else {
                        guard.pods.remove(&name);
                    }
                    drop(guard);
                    (StatusCode::OK, Json(json!({"status": "Success"})))
                },
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/pods/{name}/log",
            get(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((ns, name)): AxumPath<(String, String)>,
                 Query(params): Query<BTreeMap<String, String>>| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return (StatusCode::UNAUTHORIZED, "unauthorized".to_string()).into_response();
                    }
                    if params.get("container").map(String::as_str) != Some("sandbox")
                        || params.get("timestamps").map(String::as_str) != Some("true")
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            "missing container=sandbox or timestamps=true".to_string(),
                        )
                            .into_response();
                    }
                    let follow = params.get("follow").map(String::as_str) == Some("true");
                    let limit_bytes = params.get("limitBytes").and_then(|v| v.parse::<usize>().ok());
                    let (exists, override_res, snapshot, rx) = {
                        let guard = st.lock().unwrap();
                        (
                            guard.pods.contains_key(&name),
                            guard.log_status_override.clone(),
                            guard.pod_logs.clone(),
                            guard.log_tx.subscribe(),
                        )
                    };
                    if !exists {
                        return (StatusCode::NOT_FOUND, "not found".to_string()).into_response();
                    }
                    if let Some((code, body)) = override_res {
                        return (code, body).into_response();
                    }
                    if follow {
                        let initial = stream::once(async move { Ok::<_, std::io::Error>(Bytes::from(snapshot)) });
                        let tail = broadcast_bytes_stream(rx);
                        return (StatusCode::OK, Body::from_stream(initial.chain(tail))).into_response();
                    }
                    let mut out = snapshot.into_bytes();
                    if let Some(limit) = limit_bytes {
                        out.truncate(limit);
                    }
                    (StatusCode::OK, Body::from(out)).into_response()
                },
            ),
        )
        .route(
            "/apis/networking.k8s.io/v1/namespaces/{ns}/networkpolicies/{name}",
            patch(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((ns, name)): AxumPath<(String, String)>,
                 Json(patch_doc): Json<Value>| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return StatusCode::UNAUTHORIZED;
                    }
                    let mut guard = st.lock().unwrap();
                    if let Some(np) = guard.network_policies.get_mut(&name) {
                        if let Some(owners) = patch_doc.pointer("/metadata/ownerReferences") {
                            np["metadata"]["ownerReferences"] = owners.clone();
                        }
                        guard.events.push(format!("patch:owner:netpol:{name}"));
                        drop(guard);
                        StatusCode::OK
                    } else {
                        StatusCode::NOT_FOUND
                    }
                },
            )
            .delete(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((ns, name)): AxumPath<(String, String)>,
                 body: Bytes| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    let mut guard = st.lock().unwrap();
                    let Some(existing) = guard.network_policies.get(&name).cloned() else {
                        return (StatusCode::NOT_FOUND, Json(json!({"status": "Failure"})));
                    };
                    if !check_delete_uid(&existing, &body) {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({"message": "UID precondition failed"})),
                        );
                    }
                    guard.network_policies.remove(&name);
                    guard.events.push(format!("delete:netpol:{name}"));
                    drop(guard);
                    (StatusCode::OK, Json(json!({"status": "Success"})))
                },
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/serviceaccounts/{name}",
            patch(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((ns, name)): AxumPath<(String, String)>,
                 Json(patch_doc): Json<Value>| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return StatusCode::UNAUTHORIZED;
                    }
                    let mut guard = st.lock().unwrap();
                    if let Some(sa) = guard.service_accounts.get_mut(&name) {
                        if let Some(owners) = patch_doc.pointer("/metadata/ownerReferences") {
                            sa["metadata"]["ownerReferences"] = owners.clone();
                        }
                        guard.events.push(format!("patch:owner:sa:{name}"));
                        drop(guard);
                        StatusCode::OK
                    } else {
                        StatusCode::NOT_FOUND
                    }
                },
            )
            .delete(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((ns, name)): AxumPath<(String, String)>,
                 body: Bytes| async move {
                    if !check_auth_and_ns(&st, &headers, &ns) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    let mut guard = st.lock().unwrap();
                    let Some(existing) = guard.service_accounts.get(&name).cloned() else {
                        return (StatusCode::NOT_FOUND, Json(json!({"status": "Failure"})));
                    };
                    if !check_delete_uid(&existing, &body) {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({"message": "UID precondition failed"})),
                        );
                    }
                    guard.service_accounts.remove(&name);
                    guard.events.push(format!("delete:sa:{name}"));
                    drop(guard);
                    (StatusCode::OK, Json(json!({"status": "Success"})))
                },
            ),
        )
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });
    MockKubeServer {
        api_url: format!("http://{addr}"),
        shutdown_tx: Some(shutdown_tx),
        task: Some(task),
    }
}

#[tokio::test]
async fn full_lifecycle_owner_refs_closed_vsock_quarantine_and_ordered_teardown() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "test-sa-token".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("test-sa-token");
    let hypervisor = KubernetesHypervisor::new(cfg).unwrap();

    let (handle, mut vsock_rx) = hypervisor
        .boot_session("e2e-session-1", &test_vm_config(), &[])
        .await
        .unwrap();

    // vsock receiver fails fast (closed) instead of hanging.
    assert!(vsock_rx.recv().await.is_none());
    assert_eq!(handle.state(), VmState::Running);
    assert_eq!(handle.serial().input_fd(), -1);
    let pod_uid = handle.pod_uid().unwrap().to_string();

    // ownerReferences were attached to SA and both NetworkPolicies for GC on controller crash.
    let bundle = handle.manifest_bundle().clone();
    let (sa_owner, net_owner, qtn_owner) = {
        let guard = mock_state.lock().unwrap();
        (
            guard.service_accounts[&bundle.service_account_name]["metadata"]["ownerReferences"][0]["uid"].clone(),
            guard.network_policies[&bundle.network_policy_name]["metadata"]["ownerReferences"][0]["uid"].clone(),
            guard.network_policies[&bundle.quarantine_policy_name]["metadata"]["ownerReferences"][0]["uid"].clone(),
        )
    };
    assert_eq!(sa_owner, pod_uid);
    assert_eq!(net_owner, pod_uid);
    assert_eq!(qtn_owner, pod_uid);

    // Quarantine flips Pod label without setting stop_reason.
    handle.quarantine("dlp-egress-trigger").await.unwrap();
    assert_eq!(handle.quarantine_reason().as_deref(), Some("dlp-egress-trigger"));
    assert_eq!(handle.stop_reason(), None);

    // Teardown removes allow policy & Pod before unconditional deny policy & SA.
    handle.stop_async().await.unwrap();
    assert_eq!(handle.state(), VmState::Stopped);

    let events = mock_state.lock().unwrap().events.clone();
    let del_net = events
        .iter()
        .position(|e| e == &format!("delete:netpol:{}", bundle.network_policy_name))
        .unwrap();
    let del_pod = events
        .iter()
        .position(|e| e == &format!("delete:pod:{}", bundle.pod_name))
        .unwrap();
    let del_qtn = events
        .iter()
        .position(|e| e == &format!("delete:netpol:{}", bundle.quarantine_policy_name))
        .unwrap();
    let del_sa = events
        .iter()
        .position(|e| e == &format!("delete:sa:{}", bundle.service_account_name))
        .unwrap();
    assert!(del_net < del_pod && del_pod < del_qtn && del_qtn < del_sa);

    server.stop().await;
}

#[tokio::test]
async fn indeterminate_504_pod_create_deletes_persisted_pod_or_retains_quarantine_policy() {
    // Case A: Server persists Pod then returns 504; Pod terminates promptly -> everything cleaned up.
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "tok-504".to_string(),
        indeterminate_pod_create_504: true,
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("tok-504");
    let hv = KubernetesHypervisor::new(cfg.clone())
        .unwrap()
        .with_termination_wait(Duration::from_secs(2));

    assert!(hv.boot_session("indet-ok", &test_vm_config(), &[]).await.is_err());
    let (pods_empty, nps_empty, sas_empty) = {
        let guard = mock_state.lock().unwrap();
        (
            guard.pods.is_empty(),
            guard.network_policies.is_empty(),
            guard.service_accounts.is_empty(),
        )
    };
    assert!(pods_empty, "persisted Pod from 504 must be deleted");
    assert!(nps_empty);
    assert!(sas_empty);

    // Case B: Server persists Pod then returns 504 AND Pod refuses to delete -> quarantine policy RETAINED!
    mock_state.lock().unwrap().stick_pod_in_terminating = true;
    let short_hv = KubernetesHypervisor::new(cfg)
        .unwrap()
        .with_termination_wait(Duration::from_millis(120));
    assert!(short_hv
        .boot_session("indet-stuck", &test_vm_config(), &[])
        .await
        .is_err());
    let qtn_name = super::super::sanitize_pod_name("capsem-qtn", "indet-stuck").unwrap();
    let net_name = super::super::sanitize_pod_name("capsem-net", "indet-stuck").unwrap();
    let (pod_count, has_qtn, has_net) = {
        let guard = mock_state.lock().unwrap();
        (
            guard.pods.len(),
            guard.network_policies.contains_key(&qtn_name),
            guard.network_policies.contains_key(&net_name),
        )
    };
    assert_eq!(pod_count, 1);
    assert!(
        has_qtn,
        "unconditional deny policy must stay when 504 Pod remains alive"
    );
    assert!(!has_net, "allow policy should be removed once quarantined");
    server.stop().await;
}

#[tokio::test]
async fn cancelled_boot_session_cleans_up_created_bundle() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "cancel-tok".to_string(),
        pod_create_gate: Some((Arc::clone(&entered), Arc::clone(&release))),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("cancel-tok");
    let hv = KubernetesHypervisor::new(cfg).unwrap();

    let boot_task = tokio::spawn({
        let hv = hv.clone();
        async move { hv.boot_session("cancel-sess", &test_vm_config(), &[]).await }
    });
    entered.notified().await;
    boot_task.abort();
    let _ = boot_task.await;
    release.notify_one();

    // Wait for the spawned cleanup task on DedicatedIoRuntime to remove all created objects.
    let cleaned = capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("cancel-cleanup", Duration::from_secs(3)),
        || async {
            let guard = mock_state.lock().unwrap();
            (guard.pods.is_empty() && guard.network_policies.is_empty() && guard.service_accounts.is_empty())
                .then_some(())
        },
    )
    .await;
    assert!(cleaned.is_ok(), "cancelled boot_session leaked resources");
    server.stop().await;
}

#[tokio::test]
async fn token_rotates_on_401_and_retries_once() {
    let dir = tempfile::tempdir().unwrap();
    let token_path = dir.path().join("token");
    std::fs::write(&token_path, "old-token\n").unwrap();

    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "new-token".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("old-token");
    cfg.token_path = Some(token_path.clone());
    let hv = KubernetesHypervisor::new(cfg).unwrap();

    // Write the rotated token before calling boot_session; client sends old-token -> 401 -> reloads -> retries.
    std::fs::write(&token_path, "new-token\n").unwrap();
    let (handle, _rx) = hv.boot_session("rotate-sess", &test_vm_config(), &[]).await.unwrap();
    assert_eq!(handle.state(), VmState::Running);

    // Rotate again mid-session before stop_async.
    mock_state.lock().unwrap().expected_token = "third-token".to_string();
    std::fs::write(&token_path, "third-token\n").unwrap();
    handle.stop_async().await.unwrap();
    assert_eq!(handle.state(), VmState::Stopped);
    server.stop().await;
}

#[tokio::test]
async fn uid_precondition_prevents_deleting_replaced_pod_and_transient_503_is_retried() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "uid-tok".to_string(),
        transient_get_errors_remaining: 2,
        pod_delete_delay_polls: 1,
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("uid-tok");
    let hv = KubernetesHypervisor::new(cfg.clone())
        .unwrap()
        .with_termination_wait(Duration::from_secs(3));

    // Transient 503 during initial wait_for_pod_absent is retried and succeeds.
    mock_state.lock().unwrap().transient_get_errors_remaining = 0;
    let (h1, _rx) = hv.boot_session("retry-sess", &test_vm_config(), &[]).await.unwrap();
    mock_state.lock().unwrap().transient_get_errors_remaining = 2;
    h1.stop_async().await.unwrap();
    assert_eq!(h1.state(), VmState::Stopped);

    // Replace Pod with a different UID -> old handle's quarantine & stop_async must refuse!
    let (h2, _rx) = hv.boot_session("uid-sess", &test_vm_config(), &[]).await.unwrap();
    mock_state.lock().unwrap().pods.get_mut(h2.pod_name()).unwrap()["metadata"]["uid"] = json!("brand-new-uid-999");
    assert!(h2.quarantine("stale").await.is_err());
    assert!(h2.stop_async().await.is_err());
    assert!(mock_state.lock().unwrap().pods.contains_key(h2.pod_name()));
    drop(h2);
    server.stop().await;
}

#[tokio::test]
async fn duplicate_session_conflict_and_4xx_pod_failure_rollback_safely() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "dup-token".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("dup-token");
    let hv = KubernetesHypervisor::new(cfg).unwrap();

    let (live, _rx) = hv.boot_session("live-session", &test_vm_config(), &[]).await.unwrap();
    assert!(hv.boot_session("live-session", &test_vm_config(), &[]).await.is_err());
    let (has_live, any_delete) = {
        let guard = mock_state.lock().unwrap();
        (
            guard.pods.contains_key(live.pod_name()),
            guard.events.iter().any(|e| e.starts_with("delete:")),
        )
    };
    assert!(has_live);
    assert!(!any_delete);

    // 4xx Pod rejection rolls back only the 3 newly created auxiliary resources (does not delete Pod).
    mock_state.lock().unwrap().fail_pod_create = true;
    assert!(hv.boot_session("rb-sess", &test_vm_config(), &[]).await.is_err());
    let deletes: BTreeSet<String> = mock_state
        .lock()
        .unwrap()
        .events
        .iter()
        .filter(|e| e.starts_with("delete:"))
        .cloned()
        .collect();
    assert_eq!(deletes.len(), 3);
    assert!(!deletes.iter().any(|e| e.starts_with("delete:pod:")));
    drop(live);
    server.stop().await;
}

#[tokio::test]
async fn transient_waiting_does_not_latch_oversized_status_fails_explicitly_and_refresh_cannot_overwrite_stopped() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "st-tok".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("st-tok");
    let hv = KubernetesHypervisor::new(cfg).unwrap();

    let (handle, _rx) = hv.boot_session("st-sess", &test_vm_config(), &[]).await.unwrap();

    // Pending + ImagePullBackOff -> Booting with waiting_reason, NO stop_reason.
    mock_state.lock().unwrap().pods.get_mut(handle.pod_name()).unwrap()["status"] = json!({
        "phase": "Pending",
        "containerStatuses": [{"state": {"waiting": {"reason": "ImagePullBackOff"}}}]
    });
    assert_eq!(handle.refresh_state().await.unwrap(), VmState::Booting);
    assert_eq!(handle.stop_reason(), None);
    assert_eq!(
        handle.waiting_reason().as_deref(),
        Some("container waiting: ImagePullBackOff")
    );

    // Recover to Running -> waiting_reason cleared, stop_reason still None.
    mock_state.lock().unwrap().pods.get_mut(handle.pod_name()).unwrap()["status"] = json!({"phase": "Running"});
    assert_eq!(handle.refresh_state().await.unwrap(), VmState::Running);
    assert_eq!(handle.waiting_reason(), None);
    assert_eq!(handle.stop_reason(), None);

    // Oversized Pod status (> 256 KiB) returns an explicit size-limit error, not JSON syntax error.
    mock_state.lock().unwrap().oversized_pod_status = true;
    let err_msg = format!("{:#}", handle.refresh_state().await.unwrap_err());
    assert!(
        err_msg.contains("exceed") && err_msg.contains("bytes"),
        "got: {err_msg}"
    );
    mock_state.lock().unwrap().oversized_pod_status = false;

    // Redirect blocked.
    mock_state.lock().unwrap().redirect_all_gets = true;
    assert!(handle.refresh_state().await.is_err());
    mock_state.lock().unwrap().redirect_all_gets = false;

    // Concurrent refresh_state completing AFTER stop_async cannot overwrite VmState::Stopped.
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    mock_state.lock().unwrap().pod_get_gate = Some((Arc::clone(&entered), Arc::clone(&release)));
    let handle = Arc::new(handle);
    let refresh_task = tokio::spawn({
        let handle = Arc::clone(&handle);
        async move { handle.refresh_state().await }
    });
    entered.notified().await;
    // Clear gate so stop_async's teardown can proceed cleanly.
    mock_state.lock().unwrap().pod_get_gate = None;
    handle.stop_async().await.unwrap();
    assert_eq!(handle.state(), VmState::Stopped);
    release.notify_one();
    let _ = refresh_task.await;
    assert_eq!(handle.state(), VmState::Stopped);

    server.stop().await;
}
