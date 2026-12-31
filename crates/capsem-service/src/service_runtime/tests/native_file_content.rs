//! Native-only acceptance. No fixture state or raw owner authority crosses into Python.
use super::*;
use futures::FutureExt;
use serde_json::{json, Value};
use std::time::Duration;

mod cohort;
mod gateway;

const BYTES: &[u8] = b"original-private-guest-file-content";
type ReadTask = tokio::task::JoinHandle<Result<ProcessToService, crate::vm_files::ipc_command::IpcCommandError>>;

fn guest_file_path() -> String {
    format!("{}/capsem-native-approval-boundary.txt", capsem_proto::GUEST_WORKSPACE)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn original_guest_file_content_approve_deny_and_cancel() {
    let executable = std::env::current_exe().unwrap();
    let directory = executable.parent().unwrap();
    assert_eq!(
        executable.file_name().unwrap().to_str().unwrap(),
        cohort::artifact_name()
    );
    cohort::verify(
        directory,
        &std::fs::read(directory.join("native-file-content.json")).unwrap(),
    )
    .unwrap();
    let home =
        PathBuf::from(std::env::var_os("CAPSEM_NATIVE_ACCEPTANCE_HOME").expect("native owner must isolate HOME"));
    assert_eq!(capsem_foundation::paths::capsem_home(), home);
    assert_eq!(std::env::var_os("HOME").unwrap(), home.as_os_str());
    assert!(!home.join("settings.toml").exists(), "native home must be fresh");
    let run = private_run_dir(&home.join("run")).unwrap();
    let args = Args {
        foreground: true,
        uds_path: Some(run.join("service.sock")),
        process_binary: Some(directory.join("capsem-process")),
        proxy_binary: Some(directory.join("capsem-proxy")),
        ledger_binary: Some(directory.join("capsem-ledger")),
        gateway_binary: Some(directory.join("capsem-gateway")),
        gateway_port: Some(0),
        tray_binary: Some(directory.join("capsem-tray")),
        assets_dir: Some(PathBuf::from(
            std::env::var_os("CAPSEM_TEST_ASSETS_DIR").expect("qualified assets required"),
        )),
        parent_pid: None,
    };
    let (ready, observed) = tokio::sync::oneshot::channel();
    let service_run = run.clone();
    let service = tokio::spawn(async move {
        let owns_start = std::sync::atomic::AtomicBool::new(false);
        start_and_serve(args, service_run, &owns_start, |state| {
            let _ = ready.send(state);
        })
        .await
    });
    let state = match observed.await {
        Ok(state) => state,
        Err(_) => panic!("production startup ended before readiness: {:#?}", service.await),
    };
    assert!(state._test_tempdir.is_none());
    let result = std::panic::AssertUnwindSafe(async {
        tokio::time::timeout(Duration::from_secs(240), prove(Arc::clone(&state), &run))
            .await
            .unwrap();
    })
    .catch_unwind()
    .await;
    state.update_restart.notify_one();
    tokio::time::timeout(Duration::from_secs(30), service)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

async fn prove(state: Arc<ServiceState>, run: &StdPath) {
    let api = gateway::Gateway::ready(run).await;
    let saved = api
        .post(
            "/environments/create",
            json!({
                "request_id": capsem_crypto::uuid_v4(),
                "reason": "native guest file approval fixture",
                "specification": {
                    "name": "native-guest-file-approval",
                    "access": {"custom": {"native_guest_file_content": {
                        "name": "Native guest file approval",
                        "action": "ask",
                        "priority": 10,
                        "match": format!("file.export.path == \"{}\"", guest_file_path()),
                    }}},
                },
            }),
        )
        .await;
    assert_eq!(saved["decision"], "approved");
    assert_eq!(saved["application"], "applied");
    let created = api
        .post(
            "/vms/create",
            json!({
                "name": "native-guest-file-content", "persistent": true, "ram_mb": 2048, "cpus": 2,
                "environment": saved["result"],
            }),
        )
        .await;
    let id = created["id"].as_str().unwrap();
    let (owner_path, session) = state
        .instances
        .lock()
        .unwrap()
        .get(id)
        .map(|instance| (instance.uds_path.clone(), instance.session_dir.clone()))
        .unwrap();
    assert!(crate::owner_connection::OwnerConnection::acquire(&state, &run.join("unregistered.sock")).is_err());
    api.seed(id).await;
    let mut receipts = Vec::new();
    for decision in ["approve", "deny", "cancel"] {
        let original_id = state.next_job_id();
        let owner_state = Arc::clone(&state);
        let owner_path = owner_path.clone();
        let mut original = tokio::spawn(async move {
            crate::vm_files::send_ipc_command(
                &owner_state,
                &owner_path,
                ServiceToProcess::ReadFile {
                    id: original_id,
                    path: guest_file_path(),
                },
                Some(30),
            )
            .await
        });
        let listing = api.pending(id, &mut original).await;
        let generation = listing["generation"].as_str().unwrap();
        assert!(
            !listing.to_string().contains(std::str::from_utf8(BYTES).unwrap()),
            "review leaked held bytes"
        );
        let request = listing["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["status"] == "pending")
            .unwrap();
        let route = format!(
            "/vms/{id}/security/asks/{}/resolve",
            request["ask_id"].as_str().unwrap()
        );
        let body = json!({"generation": generation, "decision": "approve"});
        api.rejected(&route, &body, 401, false).await;
        api.rejected(&route, &json!({"decision": "approve"}), 422, true).await;
        api.rejected(
            &route,
            &json!({"generation": capsem_crypto::uuid_v4(), "decision": "approve"}),
            409,
            true,
        )
        .await;
        let wrong = format!(
            "/vms/{}/security/asks/{}/resolve",
            capsem_crypto::uuid_v4(),
            request["ask_id"].as_str().unwrap()
        );
        api.rejected(&wrong, &body, 404, true).await;
        assert!(!original.is_finished(), "invalid resolution completed original");
        if decision == "cancel" {
            original.abort();
            assert!(original.await.unwrap_err().is_cancelled());
            api.cancelled(id, request["ask_id"].as_str().unwrap()).await;
        } else {
            let receipt = api
                .post(&route, json!({"generation": generation, "decision": decision}))
                .await;
            assert_eq!(
                receipt["status"],
                if decision == "approve" { "approved" } else { "denied" }
            );
            match original.await.unwrap().unwrap() {
                ProcessToService::ReadFileResult { id: reply, data, error } => {
                    assert_eq!(reply, original_id);
                    assert_eq!(data.as_deref(), (decision == "approve").then_some(BYTES));
                    if decision == "approve" {
                        assert!(error.is_none());
                    } else {
                        let error = error.expect("denied read must report its refusal");
                        assert!(!error.contains(std::str::from_utf8(BYTES).unwrap()));
                    }
                }
                reply => panic!("wrong original reply: {reply:?}"),
            }
        }
        api.rejected(&route, &body, 409, true).await;
        receipts.push((request.clone(), generation.to_owned(), decision));
    }
    api.post(&format!("/vms/{id}/stop"), json!({})).await;
    let db = capsem_logger::DbHandle::open_external_reader(&session.join("session.db")).unwrap();
    for (receipt, generation, decision) in receipts {
        let params = [receipt["ask_id"].clone()];
        let rows: Value = serde_json::from_str(
            &db.query(
                "SELECT status,resolver,reason,event_id FROM security_ask_events WHERE ask_id=? ORDER BY id",
                &params,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let terminal = if decision == "approve" { "approved" } else { "denied" };
        assert_eq!(
            rows["rows"],
            json!([
                ["pending", null, null, receipt["event_id"]],
                [
                    terminal,
                    if decision == "cancel" {
                        format!("vm:{id}/{generation}")
                    } else {
                        "operator".to_owned()
                    },
                    if decision == "cancel" {
                        "request_cancelled"
                    } else {
                        "human_decision"
                    },
                    receipt["event_id"]
                ]
            ])
        );
        let count: Value = serde_json::from_str(
            &db.query(
                "SELECT COUNT(*) FROM fs_events WHERE event_id=?",
                &[receipt["event_id"].clone()],
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(count["rows"], json!([[1]]));
    }
}
