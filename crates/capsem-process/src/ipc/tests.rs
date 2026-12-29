use std::collections::BTreeMap;
use std::time::Duration;

use super::*;

mod approval;
mod authorization;
mod file_read;
use authorization::controller_identity;
mod classification;
mod publications;
mod reload;
mod streams;
mod write_file;
use capsem_proto::mcp_aggregator::{
    AggregatorClient, AggregatorResponse, AggregatorResult, AggregatorServerStatus, McpServerRefreshOutcome,
};
use capsem_proto::mcp_contracts::McpToolDef;
use classification::{classify_ipc_message, IpcAction};
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

#[tokio::test]
async fn exec_wait_has_no_internal_deadline() {
    let (_tx, rx) = oneshot::channel();

    let result = tokio::time::timeout(Duration::from_millis(25), await_exec_result(rx)).await;

    assert!(
        result.is_err(),
        "unfinished exec jobs must wait for command completion or the service caller timeout"
    );
}

#[tokio::test]
async fn exec_wait_returns_completed_exec_result() {
    let (tx, rx) = oneshot::channel();
    tx.send(JobResult::Exec {
        stdout: b"done\n".to_vec(),
        stderr: Vec::new(),
        exit_code: 0,
        truncated: false,
    })
    .unwrap();

    match await_exec_result(rx).await.unwrap() {
        JobResult::Exec {
            stdout,
            stderr,
            exit_code,
            ..
        } => {
            assert_eq!(stdout, b"done\n");
            assert!(stderr.is_empty());
            assert_eq!(exit_code, 0);
        }
        other => panic!("unexpected job result: {other:?}"),
    }
}

#[tokio::test]
async fn negotiated_channel_carries_typed_messages_in_both_directions() {
    let (process_stream, service_stream) = tokio::net::UnixStream::pair().unwrap();
    let mut service_stream = service_stream.into_std().unwrap();
    let service = tokio::task::spawn_blocking(move || {
        capsem_foundation::ipc_handshake::negotiate_initiator(&mut service_stream, "capsem-service-test", "").unwrap();
        let channel: (Sender<ServiceToProcess>, Receiver<ProcessToService>) = channel_from_std(service_stream).unwrap();
        channel
    });

    let ((process_tx, process_rx), stream_role, _) = open_ipc_channel(process_stream, controller_identity())
        .await
        .unwrap()
        .unwrap();
    assert!(!stream_role, "a service connection is a command connection");
    let (service_tx, service_rx) = service.await.unwrap();

    service_tx.send(ServiceToProcess::Ping).await.unwrap();
    assert!(matches!(process_rx.recv().await.unwrap(), ServiceToProcess::Ping));

    process_tx.send(ProcessToService::Pong).await.unwrap();
    assert!(matches!(service_rx.recv().await.unwrap(), ProcessToService::Pong));
}

#[tokio::test]
async fn malformed_handshake_is_refused_before_typed_ipc_starts() {
    let (process_stream, mut peer) = tokio::net::UnixStream::pair().unwrap();
    peer.write_all(&0_u32.to_be_bytes()).await.unwrap();

    assert!(open_ipc_channel(process_stream, controller_identity())
        .await
        .unwrap()
        .is_none());
}

/// The owner's IPC dispatcher as `main.rs` wires it, on a fixture policy
/// with an in-memory ledger and a canned MCP aggregator.
pub(in crate::ipc) struct Dispatcher {
    job_store: Arc<JobStore>,
    session_terminal: Arc<SessionTerminal>,
    session_browser: Arc<crate::browser::SessionBrowser>,
    ctrl_tx: crate::control_queue::Sender,
    events_tx: broadcast::Sender<ProcessToService>,
    pub(in crate::ipc) net_state: Arc<capsem_core::SandboxNetworkState>,
    pub(in crate::ipc) mcp_runtime: Arc<McpRuntime>,
    fail_mcp_list_tools: Arc<AtomicBool>,
    runtime_source: RuntimePolicySource,
    pub(in crate::ipc) ready: Arc<AtomicBool>,
}

impl Dispatcher {
    pub(in crate::ipc) fn new(temp: &std::path::Path) -> (Self, crate::control_queue::Receiver) {
        Self::with_db(temp, Arc::new(capsem_logger::DbWriter::open_in_memory(64).unwrap()))
    }

    pub(in crate::ipc) fn with_db(
        temp: &std::path::Path,
        db: Arc<capsem_logger::DbWriter>,
    ) -> (Self, crate::control_queue::Receiver) {
        let active_policy = temp.join("active_policy.toml");
        std::fs::write(&active_policy, "[user_rules]\n[corp_rules]\n[network]\n").unwrap();
        let initial_digest =
            capsem_core::net::policy_config::active_policy_digest(&std::fs::read(&active_policy).unwrap());
        let net_state = Arc::new(
            capsem_core::create_net_state_with_policy(
                "ipc-dispatch-test",
                Arc::clone(&db),
                capsem_core::net::policy::NetworkMechanics::default(),
            )
            .unwrap(),
        );
        let rule_set = capsem_core::net::policy_config::SecurityRuleSet::new(Vec::new());
        let plugins = BTreeMap::new();
        let model_endpoints = capsem_core::net::policy_config::ModelEndpointRegistry::default();
        let security_rules = Arc::new(std::sync::RwLock::new(Arc::new(rule_set.clone())));
        let plugin_policy = Arc::new(std::sync::RwLock::new(plugins.clone().into()));
        let proxy_policy = capsem_core::net::proxy_engine::ProxyPolicyHandle::new(
            capsem_core::net::proxy_engine::ProxyPolicySnapshot::new(
                initial_digest,
                capsem_core::net::policy::NetworkMechanics::default(),
                rule_set,
                plugins,
                model_endpoints,
            ),
        );
        let (aggregator, mut aggregator_rx) = AggregatorClient::channel(8);
        let fail_mcp_list_tools = Arc::new(AtomicBool::new(false));
        let fail_tools = Arc::clone(&fail_mcp_list_tools);
        tokio::spawn(async move {
            while let Some((request, response_tx)) = aggregator_rx.recv().await {
                let body = match request.method {
                    capsem_proto::mcp_aggregator::AggregatorMethod::ListServers => AggregatorResult::Servers {
                        servers: vec![AggregatorServerStatus {
                            name: "fixture".to_string(),
                            url: "stdio://fixture".to_string(),
                            enabled: true,
                            source: "config".to_string(),
                            is_stdio: true,
                            connected: true,
                            tool_count: 1,
                            resource_count: 0,
                            prompt_count: 0,
                        }],
                    },
                    capsem_proto::mcp_aggregator::AggregatorMethod::ListTools if fail_tools.load(Ordering::Relaxed) => {
                        AggregatorResult::Error {
                            error: "fixture discovery failed".to_string(),
                        }
                    }
                    capsem_proto::mcp_aggregator::AggregatorMethod::ListTools => AggregatorResult::Tools {
                        tools: vec![McpToolDef {
                            namespaced_name: "fixture__echo".to_string(),
                            original_name: "echo".to_string(),
                            description: Some("Echo fixture input".to_string()),
                            input_schema: serde_json::json!({"type": "object"}),
                            server_name: "fixture".to_string(),
                            annotations: None,
                            timeout_secs: None,
                        }],
                    },
                    capsem_proto::mcp_aggregator::AggregatorMethod::RefreshServer { server_id } => {
                        AggregatorResult::ServerRefresh {
                            outcome: if server_id == "fixture" {
                                McpServerRefreshOutcome::Refreshed
                            } else {
                                McpServerRefreshOutcome::NotConfigured
                            },
                        }
                    }
                    capsem_proto::mcp_aggregator::AggregatorMethod::CallTool { name, arguments, .. } => {
                        AggregatorResult::CallResult {
                            result: serde_json::json!({"tool": name, "arguments": arguments}),
                        }
                    }
                    _ => AggregatorResult::Error {
                        error: "unsupported in dispatcher fixture".to_string(),
                    },
                };
                let _ = response_tx.send(AggregatorResponse { id: request.id, body });
            }
        });
        let endpoint = Arc::new(
            capsem_core::net::mitm_proxy::McpEndpointState::new(
                aggregator.clone(),
                Arc::clone(&security_rules),
                plugin_policy.clone(),
                Arc::new(tokio::sync::Semaphore::new(4)),
                capsem_core::net::mitm_proxy::McpTimeouts::from_env(),
            )
            .with_builtin_ledger(Arc::clone(&db), std::collections::BTreeSet::new()),
        );
        let mcp_runtime = Arc::new(McpRuntime {
            approvals: None,
            aggregator,
            endpoint,
            db: Arc::clone(&db),
            security_rules,
            plugin_policy,
            proxy_policy,
        });
        let session_terminal = SessionTerminal::new(8);
        let job_store = Arc::new(JobStore::new());
        let (ctrl_tx, ctrl_rx) = crate::control_queue::channel(16);
        let (events_tx, _) = broadcast::channel(16);
        (
            Self {
                job_store,
                session_terminal,
                session_browser: Arc::new(crate::browser::SessionBrowser::default()),
                ctrl_tx,
                events_tx,
                net_state,
                mcp_runtime,
                fail_mcp_list_tools,
                runtime_source: RuntimePolicySource::new(active_policy),
                ready: Arc::new(AtomicBool::new(true)),
            },
            ctrl_rx,
        )
    }

    /// Serve one service connection the way the owner's accept loop does.
    pub(in crate::ipc) fn connection(&self, stream: tokio::net::UnixStream) -> tokio::task::JoinHandle<Result<()>> {
        tokio::spawn(handle_ipc_connection(
            stream,
            controller_identity(),
            "test-owner".into(),
            self.ctrl_tx.clone(),
            self.events_tx.clone(),
            Arc::clone(&self.session_terminal),
            Arc::clone(&self.session_browser),
            Arc::clone(&self.job_store),
            Arc::clone(&self.net_state),
            Arc::clone(&self.mcp_runtime),
            self.runtime_source.clone(),
            Arc::clone(&self.ready),
        ))
    }
}

#[tokio::test]
async fn credential_login_result_answers_only_the_armed_connection() {
    use capsem_proto::credential_login::CredentialLoginSubmission;

    let directory = tempfile::tempdir().unwrap();
    let (dispatcher, _) = Dispatcher::new(directory.path());
    let (owner, service) = tokio::net::UnixStream::pair().unwrap();
    let owner = dispatcher.connection(owner);
    let mut service = service.into_std().unwrap();
    let (tx, rx): (Sender<ServiceToProcess>, Receiver<ProcessToService>) = tokio::task::spawn_blocking(move || {
        capsem_foundation::ipc_handshake::negotiate_initiator(&mut service, "capsem-credential-login", "").unwrap();
        channel_from_std(service).unwrap()
    })
    .await
    .unwrap();
    let submission: CredentialLoginSubmission = serde_json::from_value(serde_json::json!({
        "ticket": "a".repeat(64), "value": "fixture-login-material",
    }))
    .unwrap();
    tx.send(ServiceToProcess::AwaitCredentialLogin {
        id: 19,
        ticket: submission.ticket.clone(),
    })
    .await
    .unwrap();
    assert!(matches!(
        rx.recv().await.unwrap(),
        ProcessToService::CredentialLoginArmed { id: 19, armed: true }
    ));
    assert!(dispatcher.job_store.credential_login.deliver(submission.clone()));
    assert!(!dispatcher.job_store.credential_login.deliver(submission));
    let ProcessToService::CredentialLoginFinished {
        id: 19,
        value: Some(value),
    } = rx.recv().await.unwrap()
    else {
        panic!("expected the owner's credential login result");
    };
    assert_eq!(value.as_str(), "fixture-login-material");
    drop(tx);
    drop(rx);
    owner.await.unwrap().unwrap();
}

#[tokio::test]
async fn negotiated_dispatcher_covers_stream_jobs_queries_and_lifecycle() {
    let temp = tempfile::tempdir().unwrap();
    let (dispatcher, mut ctrl_rx) = Dispatcher::new(temp.path());
    dispatcher.session_terminal.publish(b"boot banner\n");
    let job_store = Arc::clone(&dispatcher.job_store);
    let (process_stream, service_stream) = tokio::net::UnixStream::pair().unwrap();
    let handler = dispatcher.connection(process_stream);

    let mut service_stream = service_stream.into_std().unwrap();
    let service = tokio::task::spawn_blocking(move || {
        capsem_foundation::ipc_handshake::negotiate_initiator(&mut service_stream, "capsem-service-test", "").unwrap();
        let channel: (Sender<ServiceToProcess>, Receiver<ProcessToService>) = channel_from_std(service_stream).unwrap();
        channel
    });
    let (service_tx, service_rx) = service.await.unwrap();

    service_tx.send(ServiceToProcess::StartTerminalStream).await.unwrap();
    match service_rx.recv().await.unwrap() {
        ProcessToService::TerminalState { state } => assert!(state.reset),
        other => panic!("unexpected stream response: {other:?}"),
    }
    match service_rx.recv().await.unwrap() {
        ProcessToService::TerminalOutput { data } => assert!(String::from_utf8_lossy(&data).contains("boot banner")),
        other => panic!("unexpected display projection: {other:?}"),
    }
    service_tx
        .send(ServiceToProcess::TerminalFocus { cols: 120, rows: 40 })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::TerminalResize { cols: 120, rows: 40 }
    ));
    // The resize publication is state followed by a reconstructed display.
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::TerminalState { .. }
    ));
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::TerminalOutput { .. }
    ));
    service_tx.send(ServiceToProcess::StopTerminalStream).await.unwrap();

    service_tx.send(ServiceToProcess::Ping).await.unwrap();
    assert!(matches!(service_rx.recv().await.unwrap(), ProcessToService::Pong));

    service_tx
        .send(ServiceToProcess::TerminalInput {
            data: b"pwd\n".to_vec(),
        })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::TerminalInput { data } if data == b"pwd\n"
    ));
    service_tx
        .send(ServiceToProcess::TerminalResize { cols: 120, rows: 40 })
        .await
        .unwrap();
    assert!(
        matches!(service_rx.recv().await.unwrap(), ProcessToService::TerminalStreamEnded { reason } if reason.contains("not started"))
    );

    service_tx
        .send(ServiceToProcess::Exec {
            id: 10,
            command: "printf ok".to_string(),
            target: capsem_proto::ipc::ExecTarget::Vm,
        })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::Exec { id: 10, .. }
    ));
    job_store
        .jobs
        .lock()
        .unwrap()
        .remove(&10)
        .unwrap()
        .send(JobResult::Exec {
            stdout: b"ok".to_vec(),
            stderr: Vec::new(),
            exit_code: 0,
            truncated: false,
        })
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::ExecResult { id: 10, exit_code: 0, stdout, .. } if stdout == b"ok"
    ));

    service_tx
        .send(ServiceToProcess::ExecStream {
            id: 19,
            command: "printf live".into(),
            target: capsem_proto::ipc::ExecTarget::Workload,
        })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::Exec {
            id: 19,
            target: capsem_proto::ipc::ExecTarget::Workload,
            ..
        }
    ));
    let sender = job_store
        .active_execs
        .lock()
        .unwrap()
        .get(&19)
        .unwrap()
        .stream
        .clone()
        .unwrap();
    sender
        .send(ProcessToService::ExecOutput {
            id: 19,
            channel: capsem_proto::ExecOutputChannel::Stdout,
            data: b"live\0\xff".to_vec(),
        })
        .await
        .unwrap();
    assert!(
        matches!(service_rx.recv().await.unwrap(), ProcessToService::ExecOutput { id: 19, channel: capsem_proto::ExecOutputChannel::Stdout, data } if data == b"live\0\xff")
    );
    job_store
        .jobs
        .lock()
        .unwrap()
        .remove(&19)
        .unwrap()
        .send(JobResult::Exec {
            stdout: Vec::new(),
            stderr: Vec::new(),
            exit_code: 7,
            truncated: false,
        })
        .unwrap();
    assert!(
        matches!(service_rx.recv().await.unwrap(), ProcessToService::ExecResult { id: 19, exit_code: 7, stdout, .. } if stdout.is_empty())
    );

    service_tx
        .send(ServiceToProcess::Exec {
            id: 17,
            command: "false".to_string(),
            target: capsem_proto::ipc::ExecTarget::Vm,
        })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::Exec { id: 17, .. }
    ));
    job_store
        .jobs
        .lock()
        .unwrap()
        .remove(&17)
        .unwrap()
        .send(JobResult::Error {
            message: "exec fixture failed".to_string(),
        })
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::ExecResult {
            id: 17,
            exit_code: -1,
            stderr,
            ..
        } if stderr == b"exec fixture failed"
    ));

    service_tx
        .send(ServiceToProcess::Exec {
            id: 18,
            command: "closed".to_string(),
            target: capsem_proto::ipc::ExecTarget::Vm,
        })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::Exec { id: 18, .. }
    ));
    drop(job_store.jobs.lock().unwrap().remove(&18).unwrap());
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::ExecResult {
            id: 18,
            exit_code: -1,
            stderr,
            ..
        } if stderr == b"Exec result channel closed"
    ));

    service_tx
        .send(ServiceToProcess::WriteFile {
            id: 11,
            path: "/root/out.txt".to_string(),
            data: b"data".to_vec(),
        })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::WriteFile { id: 11, .. }
    ));
    job_store
        .jobs
        .lock()
        .unwrap()
        .remove(&11)
        .unwrap()
        .send(JobResult::WriteFile {
            success: false,
            error: Some("fixture refusal".to_string()),
        })
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::WriteFileResult {
            id: 11,
            success: false,
            ..
        }
    ));

    service_tx
        .send(ServiceToProcess::WriteFile {
            id: 19,
            path: "/root/error.txt".to_string(),
            data: Vec::new(),
        })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::WriteFile { id: 19, .. }
    ));
    job_store
        .jobs
        .lock()
        .unwrap()
        .remove(&19)
        .unwrap()
        .send(JobResult::Error {
            message: "write fixture failed".to_string(),
        })
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::WriteFileResult {
            id: 19,
            success: false,
            error: Some(error),
        } if error == "write fixture failed"
    ));

    // A write the guest could never decode is refused at once with the
    // reason, instead of being framed, dropped by the guest, and replayed
    // until the watchdog gives up.
    service_tx
        .send(ServiceToProcess::WriteFile {
            id: 21,
            path: "/root/huge.bin".to_string(),
            data: vec![0u8; capsem_proto::MAX_FRAME_SIZE as usize + 1],
        })
        .await
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::WriteFileResult {
            id: 21,
            success: false,
            error: Some(error),
        } if error.contains("too large")
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(200), ctrl_rx.recv())
            .await
            .is_err(),
        "an oversized WriteFile must never reach the guest bridge"
    );
    assert!(
        !job_store.jobs.lock().unwrap().contains_key(&21),
        "no job may be parked for a refused write"
    );

    service_tx
        .send(ServiceToProcess::ReadFile {
            id: 12,
            path: "/root/out.txt".to_string(),
        })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::ReadFile { id: 12, .. }
    ));
    job_store
        .jobs
        .lock()
        .unwrap()
        .remove(&12)
        .unwrap()
        .send(JobResult::ReadFile {
            data: Some(b"read".to_vec()),
            error: None,
        })
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::ReadFileResult { id: 12, data: Some(data), .. } if data == b"read"
    ));

    service_tx
        .send(ServiceToProcess::ReadFile {
            id: 20,
            path: "/root/missing.txt".to_string(),
        })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::ReadFile { id: 20, .. }
    ));
    job_store
        .jobs
        .lock()
        .unwrap()
        .remove(&20)
        .unwrap()
        .send(JobResult::Error {
            message: "read fixture failed".to_string(),
        })
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::ReadFileResult {
            id: 20,
            data: None,
            error: Some(error),
        } if error == "read fixture failed"
    ));

    let active_policy =
        b"[user_rules]\n[corp_rules]\n[network]\n[network.dns]\nupstreams = [\"127.0.0.1:5353\"]\n".to_vec();
    service_tx
        .send(ServiceToProcess::ReloadConfig {
            id: 30,
            active_policy: active_policy.clone(),
        })
        .await
        .unwrap();
    let applied = capsem_core::net::policy_config::active_policy_digest(&active_policy);
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::ConfigReloadResult { id: 30, active_policy_digest: Some(digest), error: None }
            if digest == applied
    ));
    assert_eq!(dispatcher.mcp_runtime.proxy_policy.snapshot().digest(), applied);
    std::fs::remove_file(dispatcher.runtime_source.active_policy_path()).unwrap();

    service_tx
        .send(ServiceToProcess::McpListServers { id: 15 })
        .await
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::McpServersResult { id: 15, servers }
            if servers.len() == 1 && servers[0].name == "fixture"
    ));
    service_tx
        .send(ServiceToProcess::McpListTools { id: 16 })
        .await
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::McpToolsResult { id: 16, tools }
            if tools.len() == 1 && tools[0].namespaced_name == "fixture__echo"
    ));
    dispatcher.fail_mcp_list_tools.store(true, Ordering::Relaxed);
    service_tx
        .send(ServiceToProcess::McpListTools { id: 26 })
        .await
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::McpToolsFailed { id: 26, error }
            if error.contains("fixture discovery failed")
    ));
    dispatcher.fail_mcp_list_tools.store(false, Ordering::Relaxed);
    service_tx
        .send(ServiceToProcess::McpRefreshServer {
            id: 24,
            server_id: "fixture".into(),
        })
        .await
        .unwrap();
    assert!(matches!(
        service_rx.recv().await.unwrap(),
        ProcessToService::McpServerRefreshResult {
            id: 24,
            outcome: McpServerRefreshOutcome::Refreshed,
        }
    ));
    service_tx
        .send(ServiceToProcess::McpCallTool {
            id: 25,
            namespaced_name: "fixture__echo".to_string(),
            arguments_json: r#"{"text":"hello"}"#.to_string(),
            caller: Some("operator".into()),
        })
        .await
        .unwrap();
    match service_rx.recv().await.unwrap() {
        ProcessToService::McpCallToolResult {
            id: 25,
            result_json: Some(result),
            error: None,
            ..
        } => {
            let result: serde_json::Value = serde_json::from_str(&result).unwrap();
            assert_eq!(result["result"]["tool"], "fixture__echo");
            assert_eq!(result["result"]["arguments"]["text"], "hello");
        }
        other => panic!("unexpected MCP call result: {other:?}"),
    }

    service_tx.send(ServiceToProcess::Suspend).await.unwrap();
    if capsem_proto::warm_suspend_available() {
        assert!(matches!(ctrl_rx.recv().await.unwrap(), ServiceToProcess::Suspend));
    } else {
        let refusal = tokio::time::timeout(std::time::Duration::from_millis(200), service_rx.recv())
            .await
            .expect("disabled suspend must reply without reaching guest control")
            .unwrap();
        assert!(matches!(refusal, ProcessToService::SuspendRolledBack { error, .. }
            if error == capsem_proto::WARM_SUSPEND_UNAVAILABLE));
        assert!(
            ctrl_rx.try_recv().is_err(),
            "disabled suspend must not cancel jobs or reach the VM"
        );
    }
    service_tx
        .send(ServiceToProcess::Shutdown { keep_files: true })
        .await
        .unwrap();
    assert!(matches!(
        ctrl_rx.recv().await.unwrap(),
        ServiceToProcess::Shutdown { keep_files: true }
    ));
    handler.await.unwrap().unwrap();
}

/// Thirty-two cable requests asked at once over the owner's socket, four
/// hundred rounds, every one answered through the dispatcher. The redis cell
/// of the private path benchmark lost one reply in thirty-two (gate
/// 20260912-190634): a closed connection's descriptor number was reused by
/// the next one before its registration had left the kqueue, and the owner
/// sat in `recv` while the service waited its eight seconds out. Failed here
/// by round twenty over the transport's own teardown; the foundation channel
/// deregisters before it closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_cable_requests_are_all_answered() {
    let temp = tempfile::tempdir().unwrap();
    let (dispatcher, _ctrl_rx) = Dispatcher::new(temp.path());
    let dispatcher = Arc::new(dispatcher);
    let socket = temp.path().join("owner.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let owner = Arc::clone(&dispatcher);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            owner.connection(stream);
        }
    });
    for round in 0..400u64 {
        let asks: Vec<_> = (0..32u64)
            .map(|n| {
                let socket = socket.clone();
                tokio::spawn(async move {
                    let id = round * 64 + n;
                    let stream = tokio::net::UnixStream::connect(&socket)
                        .await
                        .unwrap()
                        .into_std()
                        .unwrap();
                    let (stream, _) =
                        capsem_foundation::ipc_handshake::negotiate_initiator_off_worker(stream, "capsem-service", "")
                            .await
                            .unwrap();
                    let (tx, rx): (Sender<ServiceToProcess>, Receiver<ProcessToService>) =
                        channel_from_std(stream).unwrap();
                    tx.send(ServiceToProcess::LinkDetach {
                        id,
                        network: "11111111-2222-3333-4444-555555555555".into(),
                        generation: 1,
                    })
                    .await
                    .unwrap();
                    match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                        Ok(Ok(ProcessToService::LinkDetachResult { id: answered, .. })) => assert_eq!(answered, id),
                        other => panic!("ask {id} of round {round} was not answered: {other:?}"),
                    }
                })
            })
            .collect();
        for ask in asks {
            ask.await.unwrap();
        }
    }
}

#[test]
fn classify_ping() {
    assert_eq!(classify_ipc_message(&ServiceToProcess::Ping), IpcAction::HealthCheck);
}

#[test]
fn classify_terminal_input() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::TerminalInput { data: vec![0x41] }),
        IpcAction::Forward
    );
}

#[test]
fn classify_terminal_resize() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::TerminalResize { cols: 80, rows: 24 }),
        IpcAction::Forward
    );
}

#[test]
fn classify_exec() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::Exec {
            id: 1,
            command: "ls".into(),
            target: capsem_proto::ipc::ExecTarget::Vm,
        }),
        IpcAction::Job
    );
}

#[test]
fn classify_write_file() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::WriteFile {
            id: 1,
            path: "/tmp/f".into(),
            data: vec![]
        }),
        IpcAction::Job
    );
}

#[test]
fn guest_write_ledger_path_strips_guest_root_prefix() {
    assert_eq!(
        guest_write_ledger_path("/root/poem.md"),
        "poem.md",
        "session fs_events store guest-root relative paths"
    );
    assert_eq!(guest_write_ledger_path("/root/nested/poem.md"), "nested/poem.md");
}

#[test]
fn guest_write_ledger_path_strips_workspace_prefix() {
    assert_eq!(
        guest_write_ledger_path("/workspace/out.txt"),
        "out.txt",
        "workspace writes use the same relative ledger shape as the fs monitor"
    );
}

#[test]
fn guest_write_ledger_path_preserves_unknown_absolute_paths() {
    assert_eq!(
        guest_write_ledger_path("/tmp/out.txt"),
        "/tmp/out.txt",
        "unknown absolute paths stay explicit instead of being silently rewritten"
    );
}

#[test]
fn classify_read_file() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::ReadFile {
            id: 1,
            path: "/tmp/f".into()
        }),
        IpcAction::Job
    );
}

#[test]
fn classify_log_file_boundary() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::LogFileBoundary {
            id: 1,
            action: capsem_proto::ipc::FileBoundaryAction::Export,
            path: "/tmp/f".into(),
            data: vec![],
            size: 0,
            mime_type: None,
        }),
        IpcAction::Job
    );
}

#[test]
fn classify_container_pull_admission() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::AdmitContainerPull {
            id: 1,
            image: "registry.example/app:1".into(),
            registry: "registry.example".into(),
            digest: None,
        }),
        IpcAction::Job
    );
}

#[test]
fn classify_reload_config() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::ReloadConfig {
            id: 1,
            active_policy: Vec::new(),
        }),
        IpcAction::Reload
    );
}

#[test]
fn classify_shutdown() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::Shutdown { keep_files: true }),
        IpcAction::Lifecycle
    );
}

#[test]
fn classify_suspend() {
    assert_eq!(classify_ipc_message(&ServiceToProcess::Suspend), IpcAction::Lifecycle);
}

#[test]
fn classify_start_terminal_stream() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::StartTerminalStream),
        IpcAction::StreamSetup
    );
}

#[test]
fn classify_stop_terminal_stream() {
    // StopTerminalStream is the cancel side of StartTerminalStream;
    // both belong to the same dispatch category. Mis-classifying it
    // would route the message somewhere that does nothing, leaving
    // the host streaming after `capsem shell` exits -- the bug we're
    // pinning here.
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::StopTerminalStream),
        IpcAction::StreamSetup
    );
}

#[test]
fn classify_clone_state_is_a_job() {
    assert_eq!(
        classify_ipc_message(&ServiceToProcess::CloneState { id: 1 }),
        IpcAction::Job
    );
}
