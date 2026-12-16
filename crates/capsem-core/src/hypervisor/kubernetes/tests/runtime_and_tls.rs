use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Notify};

use crate::hypervisor::{Hypervisor, VmHandle};
use crate::vm::VmState;

use super::super::{KubernetesConfig, KubernetesHypervisor, KubernetesPodHandle};
use super::lifecycle::{spawn_mock_kube_api, MockKubeState};
use super::{test_vm_config, SAMPLE_IMAGE};

#[test]
fn sync_and_mixed_async_boot_sync_stop_work_across_runtimes_and_outside_tokio() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "rt-tok".to_string(),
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

    // 1) Mixed async boot_session() + synchronous VmHandle::stop() on current_thread runtime.
    let current_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    current_rt.block_on({
        let api_url = api_url.clone();
        async move {
            let mut cfg = KubernetesConfig::new(api_url, SAMPLE_IMAGE);
            cfg.set_service_account_token("rt-tok");
            let hv = KubernetesHypervisor::new(cfg).unwrap();
            let (handle, mut rx) = hv.boot_session("mixed-rt", &test_vm_config(), &[]).await.unwrap();
            assert!(rx.recv().await.is_none());
            handle.stop().unwrap();
            assert_eq!(handle.state(), VmState::Stopped);
        }
    });

    // 2) Synchronous trait calls outside any Tokio runtime (Err(_) branch of run_blocking).
    let mut cfg = KubernetesConfig::new(api_url, SAMPLE_IMAGE);
    cfg.set_service_account_token("rt-tok");
    let hv: Box<dyn Hypervisor> = Box::new(KubernetesHypervisor::new(cfg).unwrap());
    let (handle, _rx) = hv.boot(&test_vm_config(), &[]).unwrap();
    assert_eq!(handle.state(), VmState::Running);
    assert!(handle.as_any().downcast_ref::<KubernetesPodHandle>().is_some());
    assert!(!handle.supports_checkpoint());
    handle.stop().unwrap();
    assert_eq!(handle.state(), VmState::Stopped);

    let _ = done_tx.send(());
    server_thread.join().unwrap();
}

#[tokio::test]
async fn tls_ca_pinning_accepts_pinned_ca_and_rejects_untrusted_ca() {
    let (cert_der, key_der) = capsem_crypto::tls::self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let (other_cert_der, _) = capsem_crypto::tls::self_signed(vec!["127.0.0.1".to_string()]).unwrap();
    let pinned_pem = der_to_pem(cert_der.as_ref());
    let wrong_pem = der_to_pem(other_cert_der.as_ref());

    let mut server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(capsem_crypto::tls::provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .unwrap();
    server_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(stream).await else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = tls.read(&mut buf).await;
                let body = r#"{"status":"Failure","code":401}"#;
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.write_all(resp.as_bytes()).await;
                let _ = tls.shutdown().await;
            });
        }
    });

    // Wrong CA fails at TLS handshake (never sees HTTP 401).
    let mut bad_cfg = KubernetesConfig::new(format!("https://{addr}"), SAMPLE_IMAGE);
    bad_cfg.ca_pem = Some(wrong_pem);
    let bad_hv = KubernetesHypervisor::new(bad_cfg).unwrap();
    let bad_err = format!(
        "{:#}",
        bad_hv
            .boot_session("tls-bad", &test_vm_config(), &[])
            .await
            .unwrap_err()
    );
    assert!(
        !bad_err.contains("HTTP 401"),
        "untrusted CA should fail before HTTP: {bad_err}"
    );

    // Pinned CA completes TLS handshake and receives HTTP 401.
    let mut ok_cfg = KubernetesConfig::new(format!("https://{addr}"), SAMPLE_IMAGE);
    ok_cfg.ca_pem = Some(pinned_pem);
    let ok_hv = KubernetesHypervisor::new(ok_cfg).unwrap();
    let ok_err = format!(
        "{:#}",
        ok_hv.boot_session("tls-ok", &test_vm_config(), &[]).await.unwrap_err()
    );
    assert!(ok_err.contains("HTTP 401"), "pinned CA should reach HTTP 401: {ok_err}");

    server_task.abort();
}

fn der_to_pem(der: &[u8]) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::with_capacity(der.len().div_ceil(3) * 4);
    for chunk in der.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        b64.push(char::from(TABLE[((n >> 18) & 63) as usize]));
        b64.push(char::from(TABLE[((n >> 12) & 63) as usize]));
        b64.push(if chunk.len() > 1 {
            char::from(TABLE[((n >> 6) & 63) as usize])
        } else {
            '='
        });
        b64.push(if chunk.len() > 2 {
            char::from(TABLE[(n & 63) as usize])
        } else {
            '='
        });
    }
    let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in b64.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(line).unwrap());
        pem.push('\n');
    }
    pem.push_str("-----END CERTIFICATE-----\n");
    pem.into_bytes()
}

#[tokio::test]
async fn teardown_enforces_hard_deadline_against_hanging_get() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "hang-tok".to_string(),
        stick_pod_in_terminating: true,
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("hang-tok");
    let hv = KubernetesHypervisor::new(cfg)
        .unwrap()
        .with_termination_wait(Duration::from_millis(150));

    let (handle, _rx) = hv.boot_session("hang-sess", &test_vm_config(), &[]).await.unwrap();
    mock_state.lock().unwrap().hang_pod_gets = Some(Duration::from_secs(10));
    let started = std::time::Instant::now();
    assert!(handle.stop_async().await.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "hard outer deadline must preempt hanging GET"
    );
    assert!(mock_state
        .lock()
        .unwrap()
        .network_policies
        .contains_key(&handle.manifest_bundle().quarantine_policy_name));
    server.stop().await;
}

#[tokio::test]
async fn teardown_removes_allow_policy_immediately_even_when_quarantine_patch_fails() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "patch-fail-tok".to_string(),
        stick_pod_in_terminating: true,
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("patch-fail-tok");
    let hv = KubernetesHypervisor::new(cfg)
        .unwrap()
        .with_termination_wait(Duration::from_millis(80));

    let (handle, _rx) = hv.boot_session("patch-fail", &test_vm_config(), &[]).await.unwrap();
    mock_state.lock().unwrap().fail_patch_quarantine = true;
    assert!(handle.stop_async().await.is_err());

    let (has_allow, has_qtn) = {
        let guard = mock_state.lock().unwrap();
        (
            guard
                .network_policies
                .contains_key(&handle.manifest_bundle().network_policy_name),
            guard
                .network_policies
                .contains_key(&handle.manifest_bundle().quarantine_policy_name),
        )
    };
    assert!(
        !has_allow,
        "allow NetworkPolicy must be removed immediately while unconditional deny remains"
    );
    assert!(has_qtn, "unconditional deny NetworkPolicy must remain while Pod exists");

    // Once Pod finishes terminating, retrying stop_async() succeeds and cleans up remaining objects.
    {
        let mut guard = mock_state.lock().unwrap();
        guard.fail_patch_quarantine = false;
        guard.pods.remove(handle.pod_name());
    }
    handle.stop_async().await.unwrap();
    let (nps_empty, sas_empty) = {
        let guard = mock_state.lock().unwrap();
        (guard.network_policies.is_empty(), guard.service_accounts.is_empty())
    };
    assert!(nps_empty);
    assert!(sas_empty);
    server.stop().await;
}

#[tokio::test]
async fn teardown_skips_get_polls_preserves_stop_reason_and_watch_updates_dyn_vm_handle() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "ev-tok".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("ev-tok");
    let hv = KubernetesHypervisor::new(cfg)
        .unwrap()
        .with_termination_wait(Duration::from_secs(10));

    let (handle, _rx) = hv.boot_session("watch-sess", &test_vm_config(), &[]).await.unwrap();
    let dyn_handle: &dyn VmHandle = &handle;

    let subscribed = capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("watch-sub", Duration::from_secs(3)),
        || async { (mock_state.lock().unwrap().watch_tx.receiver_count() >= 1).then_some(()) },
    )
    .await;
    assert!(subscribed.is_ok(), "background watcher should subscribe to mock API");

    let ev = json!({
        "type": "MODIFIED",
        "object": {
            "metadata": {"resourceVersion": "2"},
            "status": {
                "phase": "Failed",
                "containerStatuses": [{"state": {"terminated": {"reason": "OOMKilled", "exitCode": 137}}}]
            }
        }
    });
    let _ = mock_state.lock().unwrap().watch_tx.send(format!("{ev}\n"));
    let updated = capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("watch-oom", Duration::from_secs(3)),
        || async { (dyn_handle.state() == VmState::Error).then_some(()) },
    )
    .await;
    assert!(updated.is_ok(), "watch event should update VmHandle::state()");
    assert_eq!(dyn_handle.stop_reason().as_deref(), Some("OOMKilled (exit 137)"));

    // Failed DELETE must not issue GET Pod polls and must NOT overwrite OOMKilled stop_reason.
    mock_state.lock().unwrap().fail_pod_delete = true;
    let gets_before = mock_state
        .lock()
        .unwrap()
        .events
        .iter()
        .filter(|e| *e == &format!("get:pod:{}", handle.pod_name()))
        .count();
    assert!(handle.stop_async().await.is_err());
    assert_eq!(dyn_handle.stop_reason().as_deref(), Some("OOMKilled (exit 137)"));
    assert!(handle.teardown_error().is_some());
    let gets_after = mock_state
        .lock()
        .unwrap()
        .events
        .iter()
        .filter(|e| *e == &format!("get:pod:{}", handle.pod_name()))
        .count();
    assert_eq!(
        gets_before, gets_after,
        "failed DELETE Pod must not issue GET Pod polls"
    );

    server.stop().await;
}

#[tokio::test]
async fn watch_error_resyncs_stale_get_ignored_uid_replacement_blocks_logs_and_stop_serialized() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "r2-tok".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("r2-tok");
    let hv = KubernetesHypervisor::new(cfg).unwrap();

    let (handle, _rx) = hv.boot_session("r2-sess", &test_vm_config(), &[]).await.unwrap();
    let handle = Arc::new(handle);
    let subscribed = capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("r2-sub", Duration::from_secs(3)),
        || async { (mock_state.lock().unwrap().watch_tx.receiver_count() >= 1).then_some(()) },
    )
    .await;
    assert!(subscribed.is_ok(), "status watcher must subscribe to watch stream");

    // 1) Stale Pending GET snapshot captured before a newer Running watch event cannot regress state.
    mock_state.lock().unwrap().pods.get_mut(handle.pod_name()).unwrap()["status"] = json!({"phase": "Pending"});
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    mock_state.lock().unwrap().pod_get_gate = Some((Arc::clone(&entered), Arc::clone(&release)));
    let gen_before_watch = handle.lifecycle_generation();
    let stale_task = tokio::spawn({
        let h = Arc::clone(&handle);
        async move { h.refresh_state().await }
    });
    entered.notified().await;
    mock_state.lock().unwrap().pod_get_gate = None;
    let run_ev = json!({
        "type": "MODIFIED",
        "object": {"metadata": {"resourceVersion": "3"}, "status": {"phase": "Running"}}
    });
    let _ = mock_state.lock().unwrap().watch_tx.send(format!("{run_ev}\n"));
    let watch_committed = capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("r2-watch-gen", Duration::from_secs(3)),
        || async { (handle.lifecycle_generation() > gen_before_watch).then_some(()) },
    )
    .await;
    assert!(
        watch_committed.is_ok(),
        "watch event must advance lifecycle generation before releasing stale GET"
    );
    release.notify_one();
    assert_eq!(stale_task.await.unwrap().unwrap(), VmState::Running);
    assert_eq!(handle.state(), VmState::Running);

    // 2) Watch ERROR (`"status":"Failure"`) triggers LIST resync; wait until generation advances
    // (post-LIST commit barrier, not just request receipt).
    let pod_name = handle.pod_name().to_string();
    let gen_before_list = handle.lifecycle_generation();
    let orig_uid = {
        let mut guard = mock_state.lock().unwrap();
        let pod = guard.pods.get_mut(&pod_name).unwrap();
        pod["status"] = json!({"phase": "Running"});
        let uid = pod["metadata"]["uid"].as_str().unwrap().to_string();
        let err_ev = json!({"type": "ERROR", "object": {"kind": "Status", "status": "Failure", "code": 410}});
        let _ = guard.watch_tx.send(format!("{err_ev}\n"));
        drop(guard);
        uid
    };
    let listed = capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("r2-list", Duration::from_secs(3)),
        || async {
            let saw_list = mock_state
                .lock()
                .unwrap()
                .events
                .iter()
                .any(|e| e == &format!("list:pods:{pod_name}"));
            (saw_list && handle.lifecycle_generation() > gen_before_list).then_some(())
        },
    )
    .await;
    assert!(
        listed.is_ok(),
        "watch ERROR must trigger LIST resync and commit observation"
    );

    // 3) Replaced Pod UID marks original handle Stopped and blocks subsequent sync_logs().
    {
        let mut guard = mock_state.lock().unwrap();
        guard.pods.get_mut(&pod_name).unwrap()["metadata"]["uid"] = json!("different-uid-999");
        guard.pod_logs = "2026-12-16T18:00:10Z secret-from-replacement\n".to_string();
    }
    assert_eq!(handle.refresh_state().await.unwrap(), VmState::Stopped);
    assert_eq!(handle.sync_logs().await.unwrap(), 0);

    // Restore original UID so serialized stop_async() exercises the full single-delete path.
    mock_state.lock().unwrap().pods.get_mut(&pod_name).unwrap()["metadata"]["uid"] = json!(orig_uid);

    // 4) Concurrent stop_async() calls share a single deletion *attempt* (even counting 404s).
    let (s1, s2) = tokio::join!(handle.stop_async(), handle.stop_async());
    assert!(s1.is_ok() && s2.is_ok());
    let expected_attempt = format!("delete-attempt:pod:{pod_name}");
    let pod_delete_attempts = mock_state
        .lock()
        .unwrap()
        .events
        .iter()
        .filter(|e| e.as_str() == expected_attempt)
        .count();
    assert_eq!(
        pod_delete_attempts, 1,
        "concurrent stop_async calls must serialize into one delete attempt"
    );
    assert_eq!(handle.stop_reason().as_deref(), Some("pod was replaced by a newer UID"));
    assert_eq!(handle.sync_logs().await.unwrap(), 0);
    assert!(format!("{handle:?}").contains(&pod_name));

    server.stop().await;
}

#[tokio::test]
async fn stopped_handle_cannot_read_replacement_pod_logs_and_unread_guard_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let log_a = dir.path().join("a.log");
    let writer_a = capsem_foundation::telemetry::CappedLogWriter::open(&log_a, 64 * 1024)
        .unwrap()
        .shared();
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "iso-tok".to_string(),
        watch_enabled: false,
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("iso-tok");
    let hv = KubernetesHypervisor::new(cfg.clone()).unwrap();

    // 1) Boot session A, stop it, boot session B with the same session ID, verify A cannot read B's logs.
    let mut vm_a = test_vm_config();
    vm_a.serial_log = Some(writer_a);
    let (handle_a, _) = hv.boot_session("reused-id", &vm_a, &[]).await.unwrap();
    handle_a.stop_async().await.unwrap();

    mock_state.lock().unwrap().pod_logs = "2026-12-16T18:00:20Z session-b-secret\n".to_string();
    let (handle_b, _) = hv.boot_session("reused-id", &test_vm_config(), &[]).await.unwrap();
    assert_ne!(handle_a.pod_uid(), handle_b.pod_uid());
    assert_eq!(handle_a.refresh_state().await.unwrap(), VmState::Stopped);
    assert_eq!(handle_a.sync_logs().await.unwrap(), 0);
    let bytes_a = capsem_foundation::telemetry::read_log_tail_bytes(&log_a, 64 * 1024).unwrap_or_default();
    assert!(!String::from_utf8_lossy(&bytes_a).contains("session-b-secret"));
    handle_b.stop_async().await.unwrap();

    // 2) Undetected UID replacement before stop_async() aborts without draining B's logs.
    let log_c = dir.path().join("c.log");
    let writer_c = capsem_foundation::telemetry::CappedLogWriter::open(&log_c, 64 * 1024)
        .unwrap()
        .shared();
    let mut vm_c = test_vm_config();
    vm_c.serial_log = Some(writer_c);
    mock_state.lock().unwrap().pod_logs.clear();
    let (handle_c, _) = hv.boot_session("swap-stop", &vm_c, &[]).await.unwrap();
    // Wait for the background follow=true log pump to subscribe so swapping pod_logs below
    // tests stop_async()'s UID-verified final drain deterministically without racing initial open.
    let log_sub = capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("swap-log-sub", Duration::from_secs(3)),
        || async { (mock_state.lock().unwrap().log_tx.receiver_count() >= 1).then_some(()) },
    )
    .await;
    assert!(log_sub.is_ok(), "background log pump must subscribe before UID swap");
    {
        let mut guard = mock_state.lock().unwrap();
        guard.pods.get_mut(handle_c.pod_name()).unwrap()["metadata"]["uid"] = json!("uid-after-swap");
        guard.pod_logs = "2026-12-16T18:00:30Z swapped-secret\n".to_string();
    }
    assert!(handle_c.stop_async().await.is_err());
    let bytes_c = capsem_foundation::telemetry::read_log_tail_bytes(&log_c, 64 * 1024).unwrap_or_default();
    assert!(!String::from_utf8_lossy(&bytes_c).contains("swapped-secret"));
    mock_state.lock().unwrap().pods.clear();
    mock_state.lock().unwrap().network_policies.clear();
    mock_state.lock().unwrap().service_accounts.clear();

    // 3) Dropping an unread oneshot containing an armed ProvisionedBundleGuard schedules cleanup.
    let bundle = super::super::synthesize_sandbox_bundle(&cfg, "unread-guard", &test_vm_config(), &[]).unwrap();
    let client = super::super::client::KubeApiClient::from_config(&cfg).unwrap();
    let uids = client.create_bundle(&bundle).await.unwrap();
    let rt = Arc::new(super::super::DedicatedIoRuntime::new().unwrap());
    let (tx, rx) = oneshot::channel();
    tx.send(super::super::ProvisionedBundleGuard(Some((
        rt,
        client,
        bundle,
        uids,
        super::super::status::PodObservation::unknown(),
    ))))
    .ok()
    .unwrap();
    drop(rx);
    let cleaned = capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("unread-guard-clean", Duration::from_secs(3)),
        || async {
            let guard = mock_state.lock().unwrap();
            (guard.pods.is_empty() && guard.network_policies.is_empty() && guard.service_accounts.is_empty())
                .then_some(())
        },
    )
    .await;
    assert!(cleaned.is_ok(), "dropping unread ProvisionedBundleGuard must clean up");

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_hypervisor_boot_and_stop_work_on_multi_thread_runtime() {
    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "mt-tok".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;
    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("mt-tok");
    let hv = KubernetesHypervisor::new(cfg).unwrap();
    let (handle, _rx) = hv.boot(&test_vm_config(), &[]).unwrap();
    assert_eq!(handle.state(), VmState::Running);
    handle.stop().unwrap();
    assert_eq!(handle.state(), VmState::Stopped);
    server.stop().await;
}
