use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::hypervisor::{Hypervisor, VmHandle};
use crate::vm::VmState;

use super::super::{KubernetesConfig, KubernetesHypervisor, KubernetesPodHandle, LABEL_QUARANTINED};
use super::{test_vm_config, SAMPLE_IMAGE};

#[derive(Default)]
struct MockKubeState {
    expected_token: String,
    fail_pod_create: bool,
    fail_patch_quarantine: bool,
    fail_pod_delete: bool,
    redirect_all_gets: bool,
    pod_delete_delay_polls: usize,
    stick_pod_in_terminating: bool,
    log_status_override: Option<(StatusCode, String)>,
    pods: BTreeMap<String, Value>,
    service_accounts: BTreeSet<String>,
    network_policies: BTreeSet<String>,
    events: Vec<String>,
    pod_logs: String,
}

fn check_bearer(st: &Arc<Mutex<MockKubeState>>, headers: &HeaderMap) -> bool {
    let expected = format!("Bearer {}", st.lock().unwrap().expected_token);
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) == Some(expected.as_str())
}

struct MockKubeServer {
    api_url: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl MockKubeServer {
    async fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

async fn spawn_mock_kube_api(state: Arc<Mutex<MockKubeState>>) -> MockKubeServer {
    let app = Router::new()
        .route(
            "/api/v1/namespaces/{ns}/serviceaccounts",
            post(
                |State(st): State<Arc<Mutex<MockKubeState>>>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    if !check_bearer(&st, &headers) {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": "unauthorized\x1b[31m\r\ninjected"})),
                        );
                    }
                    let conflict = {
                        let name = body["metadata"]["name"].as_str().unwrap().to_string();
                        let mut guard = st.lock().unwrap();
                        let inserted = guard.service_accounts.insert(name.clone());
                        if inserted {
                            guard.events.push(format!("create:sa:{name}"));
                        }
                        drop(guard);
                        !inserted
                    };
                    if conflict {
                        return (StatusCode::CONFLICT, Json(json!({"reason": "AlreadyExists"})));
                    }
                    (StatusCode::CREATED, Json(body))
                },
            ),
        )
        .route(
            "/apis/networking.k8s.io/v1/namespaces/{ns}/networkpolicies",
            post(
                |State(st): State<Arc<Mutex<MockKubeState>>>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    if !check_bearer(&st, &headers) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    let conflict = {
                        let name = body["metadata"]["name"].as_str().unwrap().to_string();
                        let mut guard = st.lock().unwrap();
                        let inserted = guard.network_policies.insert(name.clone());
                        if inserted {
                            guard.events.push(format!("create:netpol:{name}"));
                        }
                        drop(guard);
                        !inserted
                    };
                    if conflict {
                        return (StatusCode::CONFLICT, Json(json!({"reason": "AlreadyExists"})));
                    }
                    (StatusCode::CREATED, Json(body))
                },
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/pods",
            post(
                |State(st): State<Arc<Mutex<MockKubeState>>>, headers: HeaderMap, Json(mut body): Json<Value>| async move {
                    if !check_bearer(&st, &headers) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    let outcome = {
                        let name = body["metadata"]["name"].as_str().unwrap().to_string();
                        let mut guard = st.lock().unwrap();
                        let res = if guard.fail_pod_create {
                            Err((
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({"message": "injected pod failure"})),
                            ))
                        } else if guard.pods.contains_key(&name) {
                            Err((StatusCode::CONFLICT, Json(json!({"reason": "AlreadyExists"}))))
                        } else {
                            body["status"] = json!({"phase": "Running"});
                            guard.pods.insert(name.clone(), body.clone());
                            guard.events.push(format!("create:pod:{name}"));
                            Ok(())
                        };
                        drop(guard);
                        res
                    };
                    match outcome {
                        Ok(()) => (StatusCode::CREATED, Json(body)),
                        Err(err) => err,
                    }
                },
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/pods/{name}",
            get(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((_ns, name)): AxumPath<(String, String)>| async move {
                    if !check_bearer(&st, &headers) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"}))).into_response();
                    }
                    let mut guard = st.lock().unwrap();
                    if guard.redirect_all_gets {
                        return (StatusCode::FOUND, [(header::LOCATION, "http://169.254.169.254/")]).into_response();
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
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/pods/{name}",
            patch(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((_ns, name)): AxumPath<(String, String)>,
                 Json(patch_doc): Json<Value>| async move {
                    if !check_bearer(&st, &headers) {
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
                    let outcome = {
                        let mut guard = st.lock().unwrap();
                        let res = if guard.fail_patch_quarantine {
                            Err((StatusCode::FORBIDDEN, Json(json!({"reason": "Forbidden"}))))
                        } else {
                            let updated = guard.pods.get_mut(&name).map(|pod| {
                                if let Some(q) = patch_doc.pointer("/metadata/labels/capsem.dev~1quarantined") {
                                    pod["metadata"]["labels"][LABEL_QUARANTINED] = q.clone();
                                }
                                pod.clone()
                            });
                            if updated.is_some() {
                                guard.events.push(format!("patch:quarantine:{name}"));
                            }
                            Ok(updated)
                        };
                        drop(guard);
                        res
                    };
                    match outcome {
                        Ok(Some(pod)) => (StatusCode::OK, Json(pod)),
                        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({"status": "Failure"}))),
                        Err(err) => err,
                    }
                },
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/pods/{name}",
            delete(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((_ns, name)): AxumPath<(String, String)>| async move {
                    if !check_bearer(&st, &headers) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    let fail_del = {
                        let mut guard = st.lock().unwrap();
                        let fail = guard.fail_pod_delete;
                        if !fail {
                            guard.events.push(format!("delete:pod:{name}"));
                            if guard.stick_pod_in_terminating || guard.pod_delete_delay_polls > 0 {
                                if let Some(pod) = guard.pods.get_mut(&name) {
                                    pod["metadata"]["deletionTimestamp"] = json!("2026-12-13T23:55:00Z");
                                }
                            } else {
                                guard.pods.remove(&name);
                            }
                        }
                        drop(guard);
                        fail
                    };
                    if fail_del {
                        return (StatusCode::FORBIDDEN, Json(json!({"reason": "Forbidden"})));
                    }
                    (StatusCode::OK, Json(json!({"status": "Success"})))
                },
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/pods/{name}/log",
            get(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((_ns, _name)): AxumPath<(String, String)>| async move {
                    if !check_bearer(&st, &headers) {
                        return (StatusCode::UNAUTHORIZED, "unauthorized".to_string());
                    }
                    let guard = st.lock().unwrap();
                    if let Some((code, body)) = &guard.log_status_override {
                        return (*code, body.clone());
                    }
                    (StatusCode::OK, guard.pod_logs.clone())
                },
            ),
        )
        .route(
            "/apis/networking.k8s.io/v1/namespaces/{ns}/networkpolicies/{name}",
            delete(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((_ns, name)): AxumPath<(String, String)>| async move {
                    if !check_bearer(&st, &headers) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    {
                        let mut guard = st.lock().unwrap();
                        guard.network_policies.remove(&name);
                        guard.events.push(format!("delete:netpol:{name}"));
                        drop(guard);
                    }
                    (StatusCode::OK, Json(json!({"status": "Success"})))
                },
            ),
        )
        .route(
            "/api/v1/namespaces/{ns}/serviceaccounts/{name}",
            delete(
                |State(st): State<Arc<Mutex<MockKubeState>>>,
                 headers: HeaderMap,
                 AxumPath((_ns, name)): AxumPath<(String, String)>| async move {
                    if !check_bearer(&st, &headers) {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"})));
                    }
                    {
                        let mut guard = st.lock().unwrap();
                        guard.service_accounts.remove(&name);
                        guard.events.push(format!("delete:sa:{name}"));
                        drop(guard);
                    }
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
async fn mock_kube_api_full_sandbox_lifecycle_incremental_logs_quarantine_and_ordered_teardown() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "test-sa-token".to_string(),
        pod_logs: "line-1\n".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("test-sa-token");
    let hypervisor = KubernetesHypervisor::new(cfg).unwrap();

    let (handle, _vsock_rx) = hypervisor
        .boot_session("e2e-session-1", &test_vm_config(), &[5000])
        .await
        .unwrap();

    assert_eq!(handle.state(), VmState::Running);
    assert!(handle.serial().input_fd() >= 0);
    assert!(format!("{handle:?}").contains(handle.pod_name()));

    // Incremental log cursor: first sync emits line-1, second returns 0 (no duplicate),
    // third emits only newly appended line-2.
    let mut sub = handle.serial().subscribe();
    assert_eq!(handle.sync_logs().await.unwrap(), 7);
    assert_eq!(sub.recv().await.unwrap(), b"line-1\n");
    assert_eq!(handle.sync_logs().await.unwrap(), 0);
    mock_state.lock().unwrap().pod_logs.push_str("line-2\n");
    assert_eq!(handle.sync_logs().await.unwrap(), 7);
    assert_eq!(sub.recv().await.unwrap(), b"line-2\n");

    // 400 ContainerCreating returns Ok(0); non-startup 400 returns Err.
    mock_state.lock().unwrap().log_status_override = Some((
        StatusCode::BAD_REQUEST,
        "container \"sandbox\" in pod is waiting to start: ContainerCreating".to_string(),
    ));
    assert_eq!(handle.sync_logs().await.unwrap(), 0);
    mock_state.lock().unwrap().log_status_override =
        Some((StatusCode::BAD_REQUEST, "invalid query parameter".to_string()));
    assert!(handle.sync_logs().await.is_err());
    mock_state.lock().unwrap().log_status_override = None;

    // Quarantine flips Pod label and records quarantine_reason without polluting stop_reason.
    handle.quarantine("dlp-egress-trigger").await.unwrap();
    assert_eq!(handle.quarantine_reason().as_deref(), Some("dlp-egress-trigger"));
    assert_eq!(handle.stop_reason(), None);
    let quarantined_label = mock_state.lock().unwrap().pods.get(handle.pod_name()).unwrap()["metadata"]["labels"]
        [LABEL_QUARANTINED]
        .clone();
    assert_eq!(quarantined_label, "true");

    // Teardown removes allow policy & Pod before removing quarantine policy & SA.
    let bundle = handle.manifest_bundle().clone();
    handle.stop_async().await.unwrap();
    assert_eq!(handle.state(), VmState::Stopped);

    let (pods_empty, sa_empty, np_empty, events) = {
        let guard = mock_state.lock().unwrap();
        (
            guard.pods.is_empty(),
            guard.service_accounts.is_empty(),
            guard.network_policies.is_empty(),
            guard.events.clone(),
        )
    };
    assert!(pods_empty && sa_empty && np_empty);
    let del_net_idx = events
        .iter()
        .position(|e| e == &format!("delete:netpol:{}", bundle.network_policy_name))
        .unwrap();
    let del_pod_idx = events
        .iter()
        .position(|e| e == &format!("delete:pod:{}", bundle.pod_name))
        .unwrap();
    let del_qtn_idx = events
        .iter()
        .position(|e| e == &format!("delete:netpol:{}", bundle.quarantine_policy_name))
        .unwrap();
    let del_sa_idx = events
        .iter()
        .position(|e| e == &format!("delete:sa:{}", bundle.service_account_name))
        .unwrap();
    assert!(del_net_idx < del_pod_idx);
    assert!(del_pod_idx < del_qtn_idx);
    assert!(del_qtn_idx < del_sa_idx);

    server.stop().await;
}

#[tokio::test]
async fn teardown_waits_for_pod_404_before_lifting_quarantine_and_retains_on_timeout() {
    // Case A: Pod stays terminating across 2 polls, then disappears -> quarantine deleted ONLY after Pod gone.
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "grace-token".to_string(),
        pod_delete_delay_polls: 2,
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("grace-token");
    let hypervisor = KubernetesHypervisor::new(cfg.clone())
        .unwrap()
        .with_termination_wait(Duration::from_secs(2));

    let (handle, _rx) = hypervisor
        .boot_session("grace-sess", &test_vm_config(), &[])
        .await
        .unwrap();
    let bundle = handle.manifest_bundle().clone();
    handle.stop_async().await.unwrap();
    assert_eq!(handle.state(), VmState::Stopped);

    let events = mock_state.lock().unwrap().events.clone();
    let gone_idx = events
        .iter()
        .position(|e| e == &format!("gone:pod:{}", bundle.pod_name))
        .unwrap();
    let del_qtn_idx = events
        .iter()
        .position(|e| e == &format!("delete:netpol:{}", bundle.quarantine_policy_name))
        .unwrap();
    assert!(
        gone_idx < del_qtn_idx,
        "quarantine policy must be removed only after Pod 404"
    );

    // Case B: Pod refuses to terminate within deadline -> error returned, state Error,
    // allow policy deleted, quarantine policy RETAINED fail-closed!
    mock_state.lock().unwrap().stick_pod_in_terminating = true;
    let short_hv = KubernetesHypervisor::new(cfg)
        .unwrap()
        .with_termination_wait(Duration::from_millis(120));
    let (stuck_handle, _rx) = short_hv
        .boot_session("stuck-sess", &test_vm_config(), &[])
        .await
        .unwrap();
    let stuck_bundle = stuck_handle.manifest_bundle().clone();
    assert!(stuck_handle.stop_async().await.is_err());
    assert_eq!(stuck_handle.state(), VmState::Error);
    let remaining_np = mock_state.lock().unwrap().network_policies.clone();
    assert!(!remaining_np.contains(&stuck_bundle.network_policy_name));
    assert!(
        remaining_np.contains(&stuck_bundle.quarantine_policy_name),
        "quarantine NetworkPolicy must be retained fail-closed when Pod does not terminate"
    );

    server.stop().await;
}

#[tokio::test]
async fn duplicate_session_conflict_never_deletes_existing_live_session() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "dup-token".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("dup-token");
    let hypervisor = KubernetesHypervisor::new(cfg).unwrap();

    let (live_handle, _rx) = hypervisor
        .boot_session("live-session", &test_vm_config(), &[])
        .await
        .unwrap();
    let live_bundle = live_handle.manifest_bundle().clone();

    // Second boot with the same session_id fails on 409 and MUST NOT touch live_handle's objects.
    assert!(hypervisor
        .boot_session("live-session", &test_vm_config(), &[])
        .await
        .is_err());

    let (pod_ok, sa_ok, net_ok, qtn_ok, has_deletes) = {
        let guard = mock_state.lock().unwrap();
        (
            guard.pods.contains_key(&live_bundle.pod_name),
            guard.service_accounts.contains(&live_bundle.service_account_name),
            guard.network_policies.contains(&live_bundle.network_policy_name),
            guard.network_policies.contains(&live_bundle.quarantine_policy_name),
            guard.events.iter().any(|e| e.starts_with("delete:")),
        )
    };
    assert!(pod_ok);
    assert!(sa_ok);
    assert!(net_ok);
    assert!(qtn_ok);
    assert!(
        !has_deletes,
        "409 conflict must not roll back pre-existing session resources"
    );

    server.stop().await;
}

#[tokio::test]
async fn create_bundle_rolls_back_only_newly_created_resources_on_pod_failure() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "rollback-token".to_string(),
        fail_pod_create: true,
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("rollback-token");
    let hypervisor = KubernetesHypervisor::new(cfg).unwrap();

    assert!(hypervisor
        .boot_session("rollback-sess", &test_vm_config(), &[])
        .await
        .is_err());
    let (sa_empty, np_empty, deletes) = {
        let guard = mock_state.lock().unwrap();
        (
            guard.service_accounts.is_empty(),
            guard.network_policies.is_empty(),
            guard.events.iter().filter(|e| e.starts_with("delete:")).count(),
        )
    };
    assert!(sa_empty && np_empty);
    assert_eq!(deletes, 3, "must roll back SA and both NetworkPolicies only");

    server.stop().await;
}

#[tokio::test]
async fn pod_status_maps_deletion_timestamp_terminal_waiting_errors_blocks_redirects_and_sanitizes_401() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "status-token".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    // Wrong token fails with sanitized 401 (ANSI escape / CRLF stripped).
    let mut bad_cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    bad_cfg.set_service_account_token("wrong-token");
    let bad_hv = KubernetesHypervisor::new(bad_cfg).unwrap();
    let err = bad_hv
        .boot_session("unauth-sess", &test_vm_config(), &[])
        .await
        .unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("401"));
    assert!(!msg.contains('\x1b') && !msg.contains('\r'));

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("status-token");
    let hypervisor = KubernetesHypervisor::new(cfg).unwrap();
    let (handle, _rx) = hypervisor
        .boot_session("status-sess", &test_vm_config(), &[])
        .await
        .unwrap();

    // Terminal waiting reason -> VmState::Error + stop_reason.
    let waiting_status = json!({
        "phase": "Pending",
        "containerStatuses": [{
            "state": {
                "waiting": { "reason": "ImagePullBackOff" }
            }
        }]
    });
    mock_state.lock().unwrap().pods.get_mut(handle.pod_name()).unwrap()["status"] = waiting_status;
    assert_eq!(handle.refresh_state().await.unwrap(), VmState::Error);
    assert_eq!(
        handle.stop_reason().as_deref(),
        Some("container waiting: ImagePullBackOff")
    );

    // deletionTimestamp -> VmState::Stopping.
    {
        let mut guard = mock_state.lock().unwrap();
        guard.stick_pod_in_terminating = true;
        guard.pods.get_mut(handle.pod_name()).unwrap()["metadata"]["deletionTimestamp"] = json!("2026-12-13T23:59:00Z");
        drop(guard);
    }
    assert_eq!(handle.refresh_state().await.unwrap(), VmState::Stopping);

    // HTTP 302 redirect is refused fail-closed (never followed).
    mock_state.lock().unwrap().redirect_all_gets = true;
    assert!(handle.refresh_state().await.is_err());

    server.stop().await;
}

#[test]
fn hypervisor_trait_boot_and_vmhandle_stop_work_from_current_thread_and_single_worker_multithread_runtimes() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "trait-token".to_string(),
        ..Default::default()
    }));
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = oneshot::channel::<()>();
    let server_state = Arc::clone(&mock_state);
    let server_thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let server = spawn_mock_kube_api(server_state).await;
            let _ = addr_tx.send(server.api_url.clone());
            let _ = done_rx.await;
            server.stop().await;
        });
    });
    let api_url = addr_rx.recv().unwrap();

    // 1) Caller inside single-threaded `current_thread` runtime.
    let current_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    current_rt.block_on({
        let api_url = api_url.clone();
        async move {
            let mut cfg = KubernetesConfig::new(api_url, SAMPLE_IMAGE);
            cfg.set_service_account_token("trait-token");
            let hypervisor: Box<dyn Hypervisor> = Box::new(KubernetesHypervisor::new(cfg).unwrap());

            let (handle, _rx) = hypervisor.boot(&test_vm_config(), &[5000, 5001]).unwrap();
            assert_eq!(handle.state(), VmState::Running);
            assert!(handle.as_any().downcast_ref::<KubernetesPodHandle>().is_some());
            assert!(!handle.supports_checkpoint());
            assert!(handle.pause().is_err());

            handle.stop().unwrap();
            assert_eq!(handle.state(), VmState::Stopped);
        }
    });

    // 2) Caller inside `multi_thread` runtime with `worker_threads(1)` (must not deadlock
    //    or panic when DedicatedIoRuntime drops inside async context).
    let one_worker_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    one_worker_rt.block_on(async move {
        let mut cfg = KubernetesConfig::new(api_url, SAMPLE_IMAGE);
        cfg.set_service_account_token("trait-token");
        let hypervisor: Box<dyn Hypervisor> = Box::new(KubernetesHypervisor::new(cfg).unwrap());

        let (handle, _rx) = hypervisor.boot(&test_vm_config(), &[]).unwrap();
        assert_eq!(handle.state(), VmState::Running);
        handle.stop().unwrap();
        assert_eq!(handle.state(), VmState::Stopped);
    });

    let _ = done_tx.send(());
    server_thread.join().unwrap();
}

#[tokio::test]
async fn teardown_defers_allow_policy_on_patch_failure_and_skips_poll_on_pod_delete_failure() {
    // Case 1: PATCH quarantine fails (403) + Pod disappears after 2 polls -> allow NetworkPolicy
    // MUST NOT be deleted before Pod 404 (prevents dropping to zero matching NetworkPolicies).
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "defer-token".to_string(),
        fail_patch_quarantine: true,
        pod_delete_delay_polls: 2,
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("defer-token");
    let hypervisor = KubernetesHypervisor::new(cfg.clone())
        .unwrap()
        .with_termination_wait(Duration::from_secs(2));

    let (handle, _rx) = hypervisor
        .boot_session("defer-sess", &test_vm_config(), &[])
        .await
        .unwrap();
    let bundle = handle.manifest_bundle().clone();
    handle.stop_async().await.unwrap();
    assert_eq!(handle.state(), VmState::Stopped);

    let events = mock_state.lock().unwrap().events.clone();
    let gone_idx = events
        .iter()
        .position(|e| e == &format!("gone:pod:{}", bundle.pod_name))
        .unwrap();
    let del_net_idx = events
        .iter()
        .position(|e| e == &format!("delete:netpol:{}", bundle.network_policy_name))
        .unwrap();
    assert!(
        gone_idx < del_net_idx,
        "allow NetworkPolicy must be deferred until after Pod 404 when quarantine PATCH fails"
    );

    // Case 2: DELETE Pod fails (403) -> stop_async returns immediately without wasting
    // pod_termination_wait (10s) and retains quarantine policy fail-closed.
    {
        let mut guard = mock_state.lock().unwrap();
        guard.fail_patch_quarantine = false;
        guard.fail_pod_delete = true;
        guard.pod_delete_delay_polls = 0;
        drop(guard);
    }
    let long_wait_hv = KubernetesHypervisor::new(cfg)
        .unwrap()
        .with_termination_wait(Duration::from_secs(10));
    let (fail_del_handle, _rx) = long_wait_hv
        .boot_session("del-fail-sess", &test_vm_config(), &[])
        .await
        .unwrap();
    let fail_bundle = fail_del_handle.manifest_bundle().clone();
    let started = std::time::Instant::now();
    assert!(fail_del_handle.stop_async().await.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "failed DELETE Pod must not burn pod_termination_wait polling"
    );
    assert_eq!(fail_del_handle.state(), VmState::Error);
    assert!(mock_state
        .lock()
        .unwrap()
        .network_policies
        .contains(&fail_bundle.quarantine_policy_name));

    server.stop().await;
}

#[tokio::test]
async fn sync_logs_caps_oversized_response_at_one_mib_without_hanging() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "log-cap-token".to_string(),
        pod_logs: "x".repeat(1024 * 1024 + 4096),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("log-cap-token");
    let hypervisor = KubernetesHypervisor::new(cfg).unwrap();
    let (handle, _rx) = hypervisor
        .boot_session("log-cap-sess", &test_vm_config(), &[])
        .await
        .unwrap();

    let mut sub = handle.serial().subscribe();
    assert_eq!(handle.sync_logs().await.unwrap(), 1024 * 1024);
    assert_eq!(sub.recv().await.unwrap().len(), 1024 * 1024);
    assert_eq!(handle.sync_logs().await.unwrap(), 0);

    server.stop().await;
}
