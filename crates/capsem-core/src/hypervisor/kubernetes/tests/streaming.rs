use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use capsem_foundation::poll::{poll_until, PollOpts};

use super::super::{KubernetesConfig, KubernetesHypervisor};
use super::lifecycle::{spawn_mock_kube_api, MockKubeState};
use super::{test_vm_config, SAMPLE_IMAGE};

#[tokio::test]
async fn streaming_logs_continue_past_one_mib_and_deduplicate_without_stalling() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("serial.log");
    let writer = capsem_foundation::telemetry::CappedLogWriter::open(&log_path, 4 * 1024 * 1024)
        .unwrap()
        .shared();

    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "stream-tok".to_string(),
        pod_logs: "2026-12-16T18:00:00.000000001Z boot-start\n".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("stream-tok");
    let hv = KubernetesHypervisor::new(cfg).unwrap();

    let mut vm_cfg = test_vm_config();
    vm_cfg.serial_log = Some(writer);
    let (handle, _rx) = hv.boot_session("stream-1mib", &vm_cfg, &[]).await.unwrap();

    // Wait for initial boot-start line to be captured automatically from the follow=true pump.
    let saw_start = poll_until(PollOpts::new("log-start", Duration::from_secs(3)), || async {
        capsem_foundation::telemetry::read_log_tail_bytes(&log_path, 4 * 1024 * 1024)
            .is_some_and(|b| b == b"boot-start\n")
            .then_some(())
    })
    .await;
    assert!(
        saw_start.is_ok(),
        "background follow=true log pump must capture initial output"
    );

    // Calling sync_logs() on the same timestamped snapshot emits 0 duplicates.
    assert_eq!(handle.sync_logs().await.unwrap(), 0);

    // Push > 1 MiB of numbered timestamped lines (320 lines * 4 KiB = 1.25 MiB) plus a final sentinel.
    // Verify exact byte length and ordering via the durable serial_log (4 MiB cap) rather than a
    // 256-slot broadcast receiver so zero bytes or lines are lost.
    let pad = "x".repeat(4090);
    let mut expected = b"boot-start\n".to_vec();
    {
        let guard = mock_state.lock().unwrap();
        for i in 0..320u32 {
            let body = format!("{i:04}:{pad}\n");
            expected.extend_from_slice(body.as_bytes());
            let line = format!("2026-12-16T18:00:{:02}.{:09}Z {body}", 1 + (i / 100), (i % 100) + 1);
            let _ = guard.log_tx.send(line);
        }
        expected.extend_from_slice(b"AFTER_ONE_MIB\n");
        let _ = guard
            .log_tx
            .send("2026-12-16T18:00:10.000000001Z AFTER_ONE_MIB\n".to_string());
    }

    let saw_sentinel = poll_until(PollOpts::new("log-1mib", Duration::from_secs(5)), || async {
        capsem_foundation::telemetry::read_log_tail_bytes(&log_path, 4 * 1024 * 1024)
            .is_some_and(|b| b.ends_with(b"AFTER_ONE_MIB\n"))
            .then_some(())
    })
    .await;
    assert!(
        saw_sentinel.is_ok(),
        "log stream must persist all > 1 MiB bytes without stalling"
    );
    let persisted = capsem_foundation::telemetry::read_log_tail_bytes(&log_path, 4 * 1024 * 1024).unwrap();
    assert_eq!(
        persisted.len(),
        expected.len(),
        "log stream dropped or duplicated bytes across >1 MiB"
    );
    assert_eq!(persisted, expected, "log stream lines must match exact numbered order");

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

    handle.stop_async().await.unwrap();
    server.stop().await;
}

#[tokio::test]
async fn concurrent_sync_logs_and_rotation_do_not_duplicate_or_stall() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("serial.log");
    let writer = capsem_foundation::telemetry::CappedLogWriter::open(&log_path, 1024 * 1024)
        .unwrap()
        .shared();

    let mock_state = Arc::new(Mutex::new(MockKubeState {
        expected_token: "conc-tok".to_string(),
        pod_logs: "2026-12-16T18:00:01.000000000Z a\n2026-12-16T18:00:02.000000000Z b\n".to_string(),
        ..Default::default()
    }));
    let server = spawn_mock_kube_api(Arc::clone(&mock_state)).await;

    let mut cfg = KubernetesConfig::new(server.api_url.clone(), SAMPLE_IMAGE);
    cfg.set_service_account_token("conc-tok");
    let hv = KubernetesHypervisor::new(cfg).unwrap();

    let mut vm_cfg = test_vm_config();
    vm_cfg.serial_log = Some(writer);
    let (handle, _rx) = hv.boot_session("conc-sess", &vm_cfg, &[]).await.unwrap();
    let handle = Arc::new(handle);

    let (r1, r2) = tokio::join!(handle.sync_logs(), handle.sync_logs());
    assert!(r1.is_ok() && r2.is_ok());
    let persisted = capsem_foundation::telemetry::read_log_tail_bytes(&log_path, 1024 * 1024).unwrap();
    assert_eq!(persisted, b"a\nb\n");

    // Wait for background log pump subscription so initial snapshot isn't raced by rotation.
    let _ = poll_until(PollOpts::new("log-sub", Duration::from_secs(2)), || async {
        (mock_state.lock().unwrap().log_tx.receiver_count() >= 1).then_some(())
    })
    .await;

    // Simulate shorter rotated log file carrying a newer timestamp: must NOT stall!
    mock_state.lock().unwrap().pod_logs = "2026-12-16T18:00:05.000000000Z c\n".to_string();
    assert!(handle.sync_logs().await.is_ok());
    let persisted = capsem_foundation::telemetry::read_log_tail_bytes(&log_path, 1024 * 1024).unwrap();
    assert_eq!(persisted, b"a\nb\nc\n");

    handle.stop_async().await.unwrap();
    server.stop().await;
}
