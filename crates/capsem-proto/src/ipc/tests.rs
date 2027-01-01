//! Tests for `ipc` (extracted from inline `mod tests`).

use super::*;

mod correlation;

mod wire;

// -----------------------------------------------------------------------
// Supplemental JSON payload-shape roundtrips
// -----------------------------------------------------------------------

#[test]
fn ping_roundtrip() {
    let msg = ServiceToProcess::Ping;
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(msg2, ServiceToProcess::Ping));
}

#[test]
fn terminal_input_roundtrip() {
    let msg = ServiceToProcess::TerminalInput {
        data: vec![0x41, 0x42, 0x0a],
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ServiceToProcess::TerminalInput { data } => assert_eq!(data, vec![0x41, 0x42, 0x0a]),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn terminal_resize_roundtrip() {
    let msg = ServiceToProcess::TerminalResize { cols: 120, rows: 40 };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ServiceToProcess::TerminalResize { cols, rows } => {
            assert_eq!(cols, 120);
            assert_eq!(rows, 40);
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn shutdown_roundtrip() {
    let msg = ServiceToProcess::Shutdown { keep_files: true };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(msg2, ServiceToProcess::Shutdown { keep_files: true }));
}

#[test]
fn exec_roundtrip() {
    let msg = ServiceToProcess::Exec {
        id: 42,
        command: "echo hi".into(),
        target: ExecTarget::Workload,
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ServiceToProcess::Exec { id, command, target } => {
            assert_eq!(id, 42);
            assert_eq!(command, "echo hi");
            assert_eq!(target, ExecTarget::Workload);
        }
        _ => panic!("wrong variant"),
    }
}

/// The target is never implied: a frame without one is refused rather than
/// run somewhere its sender did not choose.
#[test]
fn exec_target_is_required_and_spelled_like_the_ledger() {
    let missing = serde_json::json!({"Exec": {"id": 1, "command": "true"}});
    assert!(serde_json::from_value::<ServiceToProcess>(missing).is_err());
    for target in [ExecTarget::Vm, ExecTarget::Workload] {
        assert_eq!(serde_json::to_value(target).unwrap(), target.as_str());
    }
}

#[test]
fn write_file_roundtrip() {
    let msg = ServiceToProcess::WriteFile {
        id: 7,
        path: "/tmp/test.txt".into(),
        data: b"hello".to_vec(),
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ServiceToProcess::WriteFile { id, path, data } => {
            assert_eq!(id, 7);
            assert_eq!(path, "/tmp/test.txt");
            assert_eq!(data, b"hello");
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn read_file_roundtrip() {
    let msg = ServiceToProcess::ReadFile {
        id: 99,
        path: "/etc/hostname".into(),
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ServiceToProcess::ReadFile { id, path } => {
            assert_eq!(id, 99);
            assert_eq!(path, "/etc/hostname");
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn log_file_boundary_roundtrip() {
    let msg = ServiceToProcess::LogFileBoundary {
        id: 101,
        action: FileBoundaryAction::Import,
        path: "notes/plan.md".into(),
        data: b"preview".to_vec(),
        size: 1_024,
        mime_type: Some("text/markdown".into()),
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ServiceToProcess::LogFileBoundary {
            id,
            action,
            path,
            data,
            size,
            mime_type,
        } => {
            assert_eq!(id, 101);
            assert_eq!(action, FileBoundaryAction::Import);
            assert_eq!(path, "notes/plan.md");
            assert_eq!(data, b"preview");
            assert_eq!(size, 1_024);
            assert_eq!(mime_type.as_deref(), Some("text/markdown"));
        }
        _ => panic!("wrong variant"),
    }
}

// -----------------------------------------------------------------------
// ProcessToService serde roundtrips
// -----------------------------------------------------------------------

#[test]
fn pong_roundtrip() {
    let msg = ProcessToService::Pong;
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(msg2, ProcessToService::Pong));
}

#[test]
fn terminal_output_roundtrip() {
    let msg = ProcessToService::TerminalOutput { data: vec![0x68, 0x69] };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::TerminalOutput { data } => assert_eq!(data, vec![0x68, 0x69]),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn state_changed_roundtrip() {
    let msg = ProcessToService::StateChanged {
        id: "vm-1".into(),
        state: "Running".into(),
        trigger: "booted".into(),
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::StateChanged { id, state, trigger } => {
            assert_eq!(id, "vm-1");
            assert_eq!(state, "Running");
            assert_eq!(trigger, "booted");
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn suspend_rollback_msgpack_roundtrip_is_distinct_from_fatal_failure() {
    let message = ProcessToService::SuspendRolledBack {
        id: "vm-checkpoint".into(),
        error: "terminal input is busy; session remains running".into(),
    };
    assert_eq!(message.reply_id(), None, "lifecycle confirmation is not an exec reply");
    let bytes = rmp_serde::to_vec_named(&message).unwrap();
    match rmp_serde::from_slice::<ProcessToService>(&bytes).unwrap() {
        ProcessToService::SuspendRolledBack { id, error } => {
            assert_eq!(id, "vm-checkpoint");
            assert_eq!(error, "terminal input is busy; session remains running");
        }
        other => panic!("recoverable rejection changed disposition: {other:?}"),
    }
}

#[test]
fn suspend_failed_msgpack_roundtrip_preserves_exact_cause() {
    let msg = ProcessToService::SuspendFailed {
        id: "vm-checkpoint".into(),
        error: "VirtioFS inode 41 is not reopenable".into(),
    };

    let bytes = rmp_serde::to_vec_named(&msg).expect("serialize suspend failure");
    let decoded: ProcessToService = rmp_serde::from_slice(&bytes).expect("deserialize suspend failure");

    match decoded {
        ProcessToService::SuspendFailed { id, error } => {
            assert_eq!(id, "vm-checkpoint");
            assert_eq!(error, "VirtioFS inode 41 is not reopenable");
        }
        other => panic!("expected typed suspend failure, got {other:?}"),
    }
}

#[test]
fn exec_result_roundtrip() {
    let msg = ProcessToService::ExecResult {
        id: 42,
        stdout: b"hello\n".to_vec(),
        stderr: b"".to_vec(),
        exit_code: 0,
        truncated: false,
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::ExecResult {
            id,
            stdout,
            stderr,
            exit_code,
            ..
        } => {
            assert_eq!(id, 42);
            assert_eq!(stdout, b"hello\n");
            assert!(stderr.is_empty());
            assert_eq!(exit_code, 0);
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn exec_result_nonzero_exit() {
    let msg = ProcessToService::ExecResult {
        id: 1,
        stdout: vec![],
        stderr: b"not found\n".to_vec(),
        exit_code: 127,
        truncated: false,
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::ExecResult { exit_code, stderr, .. } => {
            assert_eq!(exit_code, 127);
            assert_eq!(stderr, b"not found\n");
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn write_file_result_success() {
    let msg = ProcessToService::WriteFileResult {
        id: 5,
        success: true,
        error: None,
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::WriteFileResult { id, success, error } => {
            assert_eq!(id, 5);
            assert!(success);
            assert!(error.is_none());
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn write_file_result_failure() {
    let msg = ProcessToService::WriteFileResult {
        id: 5,
        success: false,
        error: Some("permission denied".into()),
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::WriteFileResult { success, error, .. } => {
            assert!(!success);
            assert_eq!(error.unwrap(), "permission denied");
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn read_file_result_success() {
    let msg = ProcessToService::ReadFileResult {
        id: 10,
        data: Some(b"file contents".to_vec()),
        error: None,
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::ReadFileResult { data, error, .. } => {
            assert_eq!(data.unwrap(), b"file contents");
            assert!(error.is_none());
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn read_file_result_not_found() {
    let msg = ProcessToService::ReadFileResult {
        id: 10,
        data: None,
        error: Some("file not found".into()),
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::ReadFileResult { data, error, .. } => {
            assert!(data.is_none());
            assert_eq!(error.unwrap(), "file not found");
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn log_file_boundary_result_roundtrip() {
    let msg = ProcessToService::LogFileBoundaryResult {
        id: 101,
        success: false,
        data: Some(b"rewritten".to_vec()),
        error: Some("ledger failed".into()),
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::LogFileBoundaryResult {
            id,
            success,
            data,
            error,
        } => {
            assert_eq!(id, 101);
            assert!(!success);
            assert_eq!(data.as_deref(), Some(&b"rewritten"[..]));
            assert_eq!(error.as_deref(), Some("ledger failed"));
        }
        _ => panic!("wrong variant"),
    }
}

// -----------------------------------------------------------------------
// Job ID correlation
// -----------------------------------------------------------------------

#[test]
fn job_ids_are_distinct() {
    let exec = ServiceToProcess::Exec {
        id: 1,
        command: "a".into(),
        target: ExecTarget::Vm,
    };
    let write = ServiceToProcess::WriteFile {
        id: 2,
        path: "/x".into(),
        data: vec![],
    };
    let read = ServiceToProcess::ReadFile {
        id: 3,
        path: "/y".into(),
    };
    let boundary = ServiceToProcess::LogFileBoundary {
        id: 4,
        action: FileBoundaryAction::Export,
        path: "/z".into(),
        data: vec![],
        size: 0,
        mime_type: None,
    };

    // Verify each preserves its own ID through serde
    let e: ServiceToProcess = serde_json::from_slice(&serde_json::to_vec(&exec).unwrap()).unwrap();
    let w: ServiceToProcess = serde_json::from_slice(&serde_json::to_vec(&write).unwrap()).unwrap();
    let r: ServiceToProcess = serde_json::from_slice(&serde_json::to_vec(&read).unwrap()).unwrap();
    let b: ServiceToProcess = serde_json::from_slice(&serde_json::to_vec(&boundary).unwrap()).unwrap();

    match (e, w, r, b) {
        (
            ServiceToProcess::Exec { id: e_id, .. },
            ServiceToProcess::WriteFile { id: w_id, .. },
            ServiceToProcess::ReadFile { id: r_id, .. },
            ServiceToProcess::LogFileBoundary { id: b_id, .. },
        ) => {
            assert_eq!(e_id, 1);
            assert_eq!(w_id, 2);
            assert_eq!(r_id, 3);
            assert_eq!(b_id, 4);
        }
        _ => panic!("wrong variants"),
    }
}

// -----------------------------------------------------------------------
// ReloadConfig
// -----------------------------------------------------------------------

#[test]
fn reload_config_roundtrip() {
    let msg = ServiceToProcess::ReloadConfig {
        id: 3,
        active_policy: b"[network]".to_vec(),
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(
        msg2,
        ServiceToProcess::ReloadConfig { id: 3, active_policy } if active_policy == b"[network]"
    ));
}

// -----------------------------------------------------------------------
// Lifecycle IPC roundtrips
// -----------------------------------------------------------------------

#[test]
fn suspend_roundtrip() {
    let msg = ServiceToProcess::Suspend;
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(msg2, ServiceToProcess::Suspend));
}

#[test]
fn shutdown_requested_roundtrip() {
    let msg = ProcessToService::ShutdownRequested { id: "vm-abc".into() };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::ShutdownRequested { id } => assert_eq!(id, "vm-abc"),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn suspend_requested_roundtrip() {
    let msg = ProcessToService::SuspendRequested { id: "vm-xyz".into() };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::SuspendRequested { id } => assert_eq!(id, "vm-xyz"),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn clone_state_roundtrip() {
    let msg = ServiceToProcess::CloneState { id: 12 };
    let bytes = serde_json::to_vec(&msg).unwrap();
    match serde_json::from_slice::<ServiceToProcess>(&bytes).unwrap() {
        ServiceToProcess::CloneState { id } => assert_eq!(id, 12),
        _ => panic!("wrong variant"),
    }
    let ready = ProcessToService::CloneStateReady { id: 12 };
    let bytes = serde_json::to_vec(&ready).unwrap();
    assert!(matches!(
        serde_json::from_slice::<ProcessToService>(&bytes).unwrap(),
        ProcessToService::CloneStateReady { id: 12 }
    ));
    let complete = ServiceToProcess::CloneStateComplete {
        id: 12,
        size_bytes: Some(4096),
        error: None,
    };
    let bytes = serde_json::to_vec(&complete).unwrap();
    assert!(matches!(
        serde_json::from_slice::<ServiceToProcess>(&bytes).unwrap(),
        ServiceToProcess::CloneStateComplete {
            id: 12,
            size_bytes: Some(4096),
            error: None
        }
    ));
    let reply = ProcessToService::CloneStateResult {
        id: 12,
        size_bytes: Some(4096),
        error: None,
    };
    let bytes = serde_json::to_vec(&reply).unwrap();
    match serde_json::from_slice::<ProcessToService>(&bytes).unwrap() {
        ProcessToService::CloneStateResult { id, size_bytes, error } => {
            assert_eq!((id, size_bytes, error), (12, Some(4096), None));
        }
        _ => panic!("wrong variant"),
    }
}

// -----------------------------------------------------------------------
// MCP IPC roundtrips
// -----------------------------------------------------------------------

#[test]
fn mcp_list_servers_roundtrip() {
    let msg = ServiceToProcess::McpListServers { id: 10 };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ServiceToProcess::McpListServers { id } => assert_eq!(id, 10),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn mcp_list_tools_roundtrip() {
    let msg = ServiceToProcess::McpListTools { id: 20 };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ServiceToProcess = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ServiceToProcess::McpListTools { id } => assert_eq!(id, 20),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn mcp_call_tool_roundtrip_msgpack() {
    // The MCP object remains exact JSON inside the MessagePack IPC envelope.
    let msg = ServiceToProcess::McpCallTool {
        id: 30,
        namespaced_name: "github__search".into(),
        arguments_json: serde_json::json!({"q": "rust"}).to_string(),
        caller: Some("operator".into()),
    };
    let bytes = rmp_serde::to_vec_named(&msg).unwrap();
    let msg2: ServiceToProcess = rmp_serde::from_slice(&bytes).unwrap();
    match msg2 {
        ServiceToProcess::McpCallTool {
            id,
            namespaced_name,
            arguments_json,
            caller,
        } => {
            assert_eq!(id, 30);
            assert_eq!(namespaced_name, "github__search");
            assert_eq!(caller.as_deref(), Some("operator"));
            let parsed: serde_json::Value = serde_json::from_str(&arguments_json).unwrap();
            assert_eq!(parsed["q"], "rust");
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn mcp_call_tool_result_roundtrip_msgpack() {
    let msg = ProcessToService::McpCallToolResult {
        id: 30,
        result_json: Some(serde_json::json!({"items": [1, 2]}).to_string()),
        event_id: Some("abcdef123456".to_string()),
        error: None,
    };
    let bytes = rmp_serde::to_vec_named(&msg).unwrap();
    let msg2: ProcessToService = rmp_serde::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::McpCallToolResult {
            id,
            result_json,
            event_id,
            error,
        } => {
            assert_eq!(id, 30);
            assert_eq!(event_id.as_deref(), Some("abcdef123456"));
            assert!(error.is_none());
            let parsed: serde_json::Value = serde_json::from_str(&result_json.unwrap()).unwrap();
            assert_eq!(parsed["items"], serde_json::json!([1, 2]));
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn mcp_servers_result_roundtrip() {
    let msg = ProcessToService::McpServersResult {
        id: 10,
        servers: vec![McpServerStatus {
            name: "github".into(),
            url: "https://mcp.github.com".into(),
            enabled: true,
            source: "claude".into(),
            is_stdio: false,
            connected: true,
            error: None,
            tool_count: 5,
        }],
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::McpServersResult { id, servers } => {
            assert_eq!(id, 10);
            assert_eq!(servers.len(), 1);
            assert_eq!(servers[0].name, "github");
            assert!(servers[0].connected);
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn mcp_tools_result_roundtrip() {
    let msg = ProcessToService::McpToolsResult {
        id: 20,
        tools: vec![McpToolStatus {
            namespaced_name: "github__search".into(),
            original_name: "search".into(),
            description: Some("Search repos".into()),
            input_schema: serde_json::json!({"type": "object"}),
            server_name: "github".into(),
            annotations: None,
        }],
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::McpToolsResult { id, tools } => {
            assert_eq!(id, 20);
            assert_eq!(tools[0].namespaced_name, "github__search");
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn mcp_tools_failure_is_distinct_from_an_empty_catalog() {
    let failed = ProcessToService::McpToolsFailed {
        id: 21,
        error: "aggregator unavailable".into(),
    };
    let encoded = serde_json::to_vec(&failed).unwrap();
    let decoded: ProcessToService = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded.reply_id(), Some(21));
    assert!(matches!(decoded, ProcessToService::McpToolsFailed { id: 21, .. }));
}

#[test]
fn mcp_call_tool_result_roundtrip() {
    let msg = ProcessToService::McpCallToolResult {
        id: 30,
        result_json: Some(serde_json::json!({"content": []}).to_string()),
        event_id: Some("abcdef123456".to_string()),
        error: None,
    };
    let bytes = serde_json::to_vec(&msg).unwrap();
    let msg2: ProcessToService = serde_json::from_slice(&bytes).unwrap();
    match msg2 {
        ProcessToService::McpCallToolResult {
            id,
            result_json,
            event_id,
            error,
        } => {
            assert_eq!(id, 30);
            assert!(result_json.is_some());
            assert_eq!(event_id.as_deref(), Some("abcdef123456"));
            assert!(error.is_none());
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn mcp_server_refresh_result_roundtrip() {
    use crate::mcp_aggregator::McpServerRefreshOutcome;

    for outcome in [
        McpServerRefreshOutcome::Refreshed,
        McpServerRefreshOutcome::NotConfigured,
        McpServerRefreshOutcome::Disabled,
        McpServerRefreshOutcome::Failed,
    ] {
        let message = ProcessToService::McpServerRefreshResult { id: 40, outcome };
        let bytes = rmp_serde::to_vec_named(&message).unwrap();
        let decoded = rmp_serde::from_slice::<ProcessToService>(&bytes).unwrap();
        assert!(matches!(
            decoded,
            ProcessToService::McpServerRefreshResult { id: 40, outcome: decoded } if decoded == outcome
        ));
    }
}

#[test]
fn exec_result_truncation_flag_survives_the_wire() {
    let msg = ProcessToService::ExecResult {
        id: 7,
        stdout: b"prefix".to_vec(),
        stderr: vec![],
        exit_code: 0,
        truncated: true,
    };

    let bytes = rmp_serde::to_vec_named(&msg).expect("serialize");
    let back: ProcessToService = rmp_serde::from_slice(&bytes).expect("deserialize");

    match back {
        ProcessToService::ExecResult { truncated, stdout, .. } => {
            assert!(truncated, "a capped result must not arrive looking complete");
            assert_eq!(stdout, b"prefix");
        }
        other => panic!("expected ExecResult, got {other:?}"),
    }
}

#[test]
fn exec_result_defaults_to_not_truncated_when_the_field_is_absent() {
    // `#[serde(default)]` keeps a producer built before the field was added
    // from being read as a truncated result.
    let json = r#"{"ExecResult":{"id":1,"stdout":[],"stderr":[],"exit_code":0}}"#;
    let msg: ProcessToService = serde_json::from_str(json).expect("older shape still decodes");

    match msg {
        ProcessToService::ExecResult { truncated, .. } => assert!(!truncated),
        other => panic!("expected ExecResult, got {other:?}"),
    }
}

#[test]
fn link_attach_roundtrip() {
    let ask = ServiceToProcess::LinkAttach {
        id: 12,
        token: "00000000000000bb".into(),
        network: "8f5a1e6e-3c2a-4b4d-9c1e-1a2b3c4d5e6f".into(),
        network_name: "team".into(),
        address: std::net::Ipv4Addr::new(10, 128, 5, 2),
        prefix: 24,
        generation: 7,
    };
    let bytes = rmp_serde::to_vec_named(&ask).unwrap();
    let back: ServiceToProcess = rmp_serde::from_slice(&bytes).unwrap();
    assert!(matches!(
        back,
        ServiceToProcess::LinkAttach { id: 12, ref token, generation: 7, .. } if token == "00000000000000bb"
    ));
    let answer = ProcessToService::LinkAttachResult {
        id: 12,
        handoff_socket: "/run/instances/vm-handoff.sock".into(),
        error: None,
    };
    let bytes = rmp_serde::to_vec_named(&answer).unwrap();
    let back: ProcessToService = rmp_serde::from_slice(&bytes).unwrap();
    assert!(matches!(
        back,
        ProcessToService::LinkAttachResult {
            id: 12,
            error: None,
            ..
        }
    ));
}

#[test]
fn container_pull_admission_roundtrips_without_credentials() {
    let request = ServiceToProcess::AdmitContainerPull {
        id: 13,
        image: "registry.example/private/app@sha256:abcd".into(),
        registry: "registry.example".into(),
        digest: Some("sha256:abcd".into()),
    };
    let bytes = rmp_serde::to_vec_named(&request).unwrap();
    let decoded: ServiceToProcess = rmp_serde::from_slice(&bytes).unwrap();
    assert!(matches!(
        decoded,
        ServiceToProcess::AdmitContainerPull {
            id: 13,
            ref image,
            ref registry,
            digest: Some(ref digest),
        } if image == "registry.example/private/app@sha256:abcd"
            && registry == "registry.example"
            && digest == "sha256:abcd"
    ));

    let response = ProcessToService::ContainerPullAdmission {
        id: 13,
        error: Some("blocked by policy".into()),
        policy_refused: true,
    };
    let bytes = rmp_serde::to_vec_named(&response).unwrap();
    let decoded: ProcessToService = rmp_serde::from_slice(&bytes).unwrap();
    assert!(matches!(
        decoded,
        ProcessToService::ContainerPullAdmission {
            id: 13,
            policy_refused: true,
            ref error,
        } if error.as_deref() == Some("blocked by policy")
    ));
}

#[test]
fn cable_requests_round_trip_with_the_address_the_guest_will_use() {
    let address = std::net::Ipv4Addr::new(10, 128, 5, 9);
    for message in [
        ServiceToProcess::LinkAttach {
            id: 1,
            token: "00000000000000aa".into(),
            network: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
            network_name: "team".into(),
            address,
            prefix: 24,
            generation: 4,
        },
        ServiceToProcess::LinkDetach {
            id: 2,
            network: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
            generation: 5,
        },
        ServiceToProcess::PlugCable {
            cable: 3,
            address,
            prefix: 24,
        },
        ServiceToProcess::UnplugCable { cable: 3 },
    ] {
        let bytes = rmp_serde::to_vec_named(&message).unwrap();
        let decoded: ServiceToProcess = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(rmp_serde::to_vec_named(&decoded).unwrap(), bytes, "{message:?}");
    }
    let reply = ProcessToService::LinkDetachResult { id: 2, error: None };
    let bytes = rmp_serde::to_vec_named(&reply).unwrap();
    let decoded: ProcessToService = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(rmp_serde::to_vec_named(&decoded).unwrap(), bytes);
}
