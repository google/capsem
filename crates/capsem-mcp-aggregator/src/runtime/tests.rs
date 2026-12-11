//! Aggregator runtime behavior and CLI contract tests.

use std::collections::HashMap;

use super::*;

#[tokio::test]
async fn oversized_result_returns_error_then_preserves_next_reply() {
    let (mut writer, mut reader) = tokio::io::duplex(256);
    let oversized = AggregatorResponse {
        id: 7,
        body: AggregatorResult::CallResult {
            result: serde_json::json!({"content": "x".repeat(16 * 1024 * 1024)}),
        },
    };
    write_bounded_response(&mut writer, &oversized).await.unwrap();
    let first: AggregatorResponse = read_frame(&mut reader).await.unwrap().unwrap();
    assert_eq!(first.id, 7);
    let AggregatorResult::Error { error } = first.body else {
        panic!("oversized result must be an error")
    };
    assert!(error.contains("exceeds"));
    assert!(error.contains("tool may already have run"), "{error}");
    let next = AggregatorResponse {
        id: 8,
        body: AggregatorResult::Ok { ok: true },
    };
    write_bounded_response(&mut writer, &next).await.unwrap();
    let second: AggregatorResponse = read_frame(&mut reader).await.unwrap().unwrap();
    assert_eq!(second.id, 8);
    assert!(matches!(second.body, AggregatorResult::Ok { ok: true }));
}

fn http_def(name: &str) -> McpServerDef {
    McpServerDef {
        name: name.to_string(),
        url: format!("https://{name}.example.com/v1"),
        command: None,
        args: vec![],
        env: HashMap::new(),
        headers: HashMap::new(),
        auth: None,
        enabled: true,
        source: "test".to_string(),
        pool_size: None,
        pool_safe_tools: Vec::new(),
        sandbox_slot: None,
    }
}

/// A manager holding definitions but never initialized, so no test here opens a
/// socket. `handle_request` only reaches the network through `Refresh`, and that
/// test uses disabled definitions.
fn manager(defs: Vec<McpServerDef>) -> Arc<RwLock<McpServerManager>> {
    Arc::new(RwLock::new(McpServerManager::new(defs, reqwest::Client::new())))
}

#[tokio::test]
async fn framing_error_stops_before_following_bytes_are_reinterpreted() {
    use tokio::io::AsyncWriteExt;

    let (mut writer, mut reader) = tokio::io::duplex(1024);
    tokio::spawn(async move {
        writer
            .write_all(&u32::MAX.to_be_bytes())
            .await
            .expect("write oversized prefix");
        write_frame(
            &mut writer,
            &AggregatorRequest {
                id: 42,
                method: AggregatorMethod::ListServers,
            },
        )
        .await
        .expect("write bytes following corrupt prefix");
    });

    let request = read_next_request(&mut reader).await;

    assert!(
        request.is_none(),
        "bytes after a framing error have unknowable alignment and must not be parsed"
    );
}

async fn dispatch(mgr: &Arc<RwLock<McpServerManager>>, id: u64, method: AggregatorMethod) -> AggregatorResponse {
    handle_request(mgr, AggregatorRequest { id, method }).await
}

#[tokio::test]
async fn sandbox_catalogs_attempt_only_selected_slots_and_require_a_spawn_capability() {
    let server = crate::test_support::spawn_recording_mcp_server().await.unwrap();
    let mut preferred = http_def("selected");
    preferred.url.clear();
    preferred.sandbox_slot = Some(0);
    let mut sibling = preferred.clone();
    sibling.name = "sibling".into();
    sibling.sandbox_slot = Some(1);
    let mut static_server = preferred.clone();
    static_server.name = "builtin".into();
    static_server.sandbox_slot = None;
    static_server.url = server.url.clone();
    let mut manager = McpServerManager::new(vec![preferred, sibling, static_server], reqwest::Client::new());
    manager.initialize_static().await.unwrap();
    assert!(manager.is_running("builtin"));
    assert!(!manager.is_running("selected"));
    assert!(!manager.is_running("sibling"));

    let manager = RwLock::new(manager);
    let gate = tokio::sync::Mutex::new(());
    let selected = AggregatorMethod::CallTool {
        name: "selected__echo".into(),
        arguments: serde_json::json!({"message":"selected only"}),
        timeout_ms: Some(5_000),
    };
    start_sandbox_servers(&manager, &gate, &selected).await;
    {
        let current = manager.read().unwrap();
        assert!(!current.is_running("selected"));
        assert!(!current.is_running("sibling"));
        assert!(current.pending_sandbox(Some("selected")).is_none());
        assert!(current.pending_sandbox(Some("sibling")).is_some());
        drop(current);
    }

    start_sandbox_servers(&manager, &gate, &AggregatorMethod::ListTools).await;
    {
        let mut current = manager.write().unwrap();
        assert!(!current.is_running("sibling"));
        assert!(current.pending_sandbox(Some("sibling")).is_none());
        assert!(current.update_sandbox_enabled(&[false]).is_err());
        assert!(current.definitions()[0].enabled);
        current.update_sandbox_enabled(&[false, true]).unwrap();
        assert!(!current.is_running("selected"));
        assert!(current.pending_sandbox(Some("selected")).is_none());
        let names: Vec<_> = current
            .tool_catalog()
            .iter()
            .map(|tool| tool.namespaced_name.as_str())
            .collect();
        assert_eq!(names, ["builtin__echo"]);
        current.update_sandbox_enabled(&[true, true]).unwrap();
        assert!(!current.is_running("selected"));
        assert!(current.pending_sandbox(Some("selected")).is_some());
        drop(current);
    }
    start_sandbox_servers(&manager, &gate, &selected).await;
    assert!(!manager.read().unwrap().is_running("selected"));
}

#[tokio::test]
async fn tool_dispatch_returns_the_upstream_result_with_its_request_id() {
    let server = crate::test_support::spawn_recording_mcp_server().await.unwrap();
    let mut def = http_def("recording");
    def.url = server.url.clone();
    let mut mgr = McpServerManager::new(vec![def.clone()], reqwest::Client::new());
    mgr.connect_and_initialize(&def).await.unwrap();
    let mgr = Arc::new(RwLock::new(mgr));

    let response = dispatch(
        &mgr,
        731,
        AggregatorMethod::CallTool {
            name: "recording__echo".into(),
            arguments: serde_json::json!({"message": "correlated"}),
            timeout_ms: Some(5_000),
        },
    )
    .await;

    assert_eq!(response.id, 731);
    let AggregatorResult::CallResult { result } = response.body else {
        panic!("expected upstream tool result, got {:?}", response.body);
    };
    assert_eq!(result["content"][0]["text"], "echo:correlated");
    assert_eq!(
        server.state.tool_calls(),
        vec![crate::test_support::RecordedMcpToolCall {
            tool: "echo".into(),
            arguments: serde_json::json!({"message": "correlated"}),
        }]
    );
}

#[tokio::test]
async fn a_hanging_dispatch_keeps_catalog_reads_available_and_returns_its_timeout() {
    let server = crate::test_support::spawn_hanging_mcp_server().await.unwrap();
    let mut def = http_def("hanging");
    def.url = server.url.clone();
    let mut mgr = McpServerManager::new(vec![def.clone()], reqwest::Client::new());
    mgr.connect_and_initialize(&def).await.unwrap();
    let mgr = Arc::new(RwLock::new(mgr));
    let call = dispatch(
        &mgr,
        732,
        AggregatorMethod::CallTool {
            name: "hanging__hang".into(),
            arguments: serde_json::json!({}),
            timeout_ms: Some(300),
        },
    );
    let catalog = async {
        tokio::task::yield_now().await;
        assert!(
            mgr.try_write().is_ok(),
            "an in-flight upstream request must release the manager lock"
        );
        let response = tokio::time::timeout(
            std::time::Duration::from_millis(150),
            dispatch(&mgr, 733, AggregatorMethod::ListTools),
        )
        .await
        .expect("an in-flight upstream request must not hold the manager lock");
        assert_eq!(response.id, 733);
        let AggregatorResult::Tools { tools } = response.body else {
            panic!("expected tools, got {:?}", response.body);
        };
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].namespaced_name, "hanging__hang");
    };
    let (response, ()) = tokio::join!(call, catalog);
    assert_eq!(response.id, 732);
    let error = error_text(&response.body);
    assert!(error.to_lowercase().contains("timeout"), "{error}");
}

#[tokio::test]
async fn unsupported_resource_and_prompt_replies_preserve_the_remote_error() {
    let server = crate::test_support::spawn_recording_mcp_server().await.unwrap();
    let mut def = http_def("recording");
    def.url = server.url.clone();
    let mut mgr = McpServerManager::new(vec![def.clone()], reqwest::Client::new());
    mgr.connect_and_initialize(&def).await.unwrap();
    let mgr = Arc::new(RwLock::new(mgr));
    let methods = [
        AggregatorMethod::ReadResource {
            uri: capsem_proto::mcp_contracts::namespace_resource_uri("recording", "file:///missing"),
            timeout_ms: Some(5_000),
        },
        AggregatorMethod::GetPrompt {
            name: "recording__missing".into(),
            arguments: serde_json::json!({"topic": "missing"}),
            timeout_ms: Some(5_000),
        },
    ];
    for (offset, method) in methods.into_iter().enumerate() {
        let id = 734 + offset as u64;
        let response = dispatch(&mgr, id, method).await;
        assert_eq!(response.id, id);
        let error = error_text(&response.body);
        assert!(error.contains("-32601"), "remote method-not-found code lost: {error}");
    }
}

// ── Correlation ────────────────────────────────────────────────────
//
// Responses travel back out of order -- handlers run concurrently and a single
// writer task drains them -- so capsem-process matches them to requests purely
// by `id`. A handler that dropped or rewrote the id would silently misroute a
// reply into another caller's result.

#[tokio::test]
async fn every_method_echoes_the_request_id() {
    let mgr = manager(vec![http_def("github")]);
    let methods = vec![
        AggregatorMethod::ListServers,
        AggregatorMethod::ListTools,
        AggregatorMethod::ListResources,
        AggregatorMethod::ListPrompts,
        AggregatorMethod::CallTool {
            name: "github__search".to_string(),
            arguments: serde_json::json!({}),
            timeout_ms: None,
        },
        AggregatorMethod::ReadResource {
            uri: "github__file:///x".to_string(),
            timeout_ms: None,
        },
        AggregatorMethod::GetPrompt {
            name: "github__review".to_string(),
            arguments: serde_json::json!({}),
            timeout_ms: None,
        },
        AggregatorMethod::Shutdown,
    ];

    for (offset, method) in methods.into_iter().enumerate() {
        let id = 9_000 + offset as u64;
        assert_eq!(dispatch(&mgr, id, method).await.id, id);
    }
}

// ── Status projection ──────────────────────────────────────────────

#[tokio::test]
async fn list_servers_reports_definitions_as_disconnected_before_initialize() {
    let mgr = manager(vec![http_def("github")]);

    let resp = dispatch(&mgr, 1, AggregatorMethod::ListServers).await;
    let AggregatorResult::Servers { servers } = resp.body else {
        panic!("expected Servers, got {:?}", resp.body);
    };

    assert_eq!(servers.len(), 1);
    let s = &servers[0];
    assert_eq!(s.name, "github");
    assert_eq!(s.url, "https://github.example.com/v1");
    assert_eq!(s.source, "test");
    assert!(s.enabled);
    assert!(!s.is_stdio);
    assert!(!s.connected, "never initialized, so it must not read connected");
    assert_eq!(s.tool_count, 0);
    assert_eq!(s.resource_count, 0);
    assert_eq!(s.prompt_count, 0);
}

#[tokio::test]
async fn list_servers_distinguishes_stdio_and_disabled_definitions() {
    let mut stdio = http_def("local");
    stdio.url = String::new();
    stdio.command = Some("/usr/bin/local-mcp".to_string());
    let mut off = http_def("off");
    off.enabled = false;

    let mgr = manager(vec![stdio, off]);
    let resp = dispatch(&mgr, 2, AggregatorMethod::ListServers).await;
    let AggregatorResult::Servers { servers } = resp.body else {
        panic!("expected Servers, got {:?}", resp.body);
    };

    assert!(servers[0].is_stdio, "command-backed server is stdio");
    assert!(!servers[1].enabled);
    assert!(!servers[1].is_stdio, "url-backed server is not stdio");
}

#[tokio::test]
async fn catalogs_are_empty_before_any_server_is_initialized() {
    let mgr = manager(vec![http_def("github")]);

    let tools = dispatch(&mgr, 3, AggregatorMethod::ListTools).await;
    let AggregatorResult::Tools { tools } = tools.body else {
        panic!("expected Tools");
    };
    assert!(tools.is_empty());

    let resources = dispatch(&mgr, 4, AggregatorMethod::ListResources).await;
    let AggregatorResult::Resources { resources } = resources.body else {
        panic!("expected Resources");
    };
    assert!(resources.is_empty());

    let prompts = dispatch(&mgr, 5, AggregatorMethod::ListPrompts).await;
    let AggregatorResult::Prompts { prompts } = prompts.body else {
        panic!("expected Prompts");
    };
    assert!(prompts.is_empty());
}

// ── Adversarial dispatch ───────────────────────────────────────────
//
// Tool names, resource URIs, and prompt names originate outside this process.
// An unresolvable one must come back as a structured Error the driver can
// forward, never a panic that takes the whole aggregator (and every in-flight
// request on it) down.

fn error_text(body: &AggregatorResult) -> &str {
    match body {
        AggregatorResult::Error { error } => error,
        other => panic!("expected Error, got {other:?}"),
    }
}

#[tokio::test]
async fn unresolvable_tool_call_returns_an_error_result() {
    let mgr = manager(vec![http_def("github")]);
    let resp = dispatch(
        &mgr,
        6,
        AggregatorMethod::CallTool {
            name: "nosuch__tool".to_string(),
            arguments: serde_json::json!({"q": 1}),
            timeout_ms: None,
        },
    )
    .await;
    assert!(!error_text(&resp.body).is_empty());
}

#[tokio::test]
async fn unresolvable_resource_read_returns_an_error_result() {
    let mgr = manager(vec![http_def("github")]);
    let resp = dispatch(
        &mgr,
        7,
        AggregatorMethod::ReadResource {
            uri: "nosuch__file:///etc/passwd".to_string(),
            timeout_ms: None,
        },
    )
    .await;
    assert!(!error_text(&resp.body).is_empty());
}

#[tokio::test]
async fn unresolvable_prompt_get_returns_an_error_result() {
    let mgr = manager(vec![http_def("github")]);
    let resp = dispatch(
        &mgr,
        8,
        AggregatorMethod::GetPrompt {
            name: "nosuch__prompt".to_string(),
            arguments: serde_json::json!({}),
            timeout_ms: None,
        },
    )
    .await;
    assert!(!error_text(&resp.body).is_empty());
}

#[tokio::test]
async fn malformed_namespaced_names_are_rejected_without_panicking() {
    let mgr = manager(vec![http_def("github")]);
    for name in ["", "__", "no_separator", "github__", "__tool", "a__b__c"] {
        let resp = dispatch(
            &mgr,
            10,
            AggregatorMethod::CallTool {
                name: name.to_string(),
                arguments: serde_json::Value::Null,
                timeout_ms: None,
            },
        )
        .await;
        assert!(
            matches!(resp.body, AggregatorResult::Error { .. }),
            "{name:?} should resolve to an Error, got {:?}",
            resp.body
        );
    }
}

// ── Lifecycle ──────────────────────────────────────────────────────

#[tokio::test]
async fn refresh_reports_disabled_and_unconfigured_servers_without_changing_definitions() {
    let mut disabled = http_def("disabled");
    disabled.enabled = false;
    let mgr = manager(vec![http_def("configured"), disabled]);

    for (id, name, expected) in [
        (11, "disabled", McpServerRefreshOutcome::Disabled),
        (12, "unconfigured", McpServerRefreshOutcome::NotConfigured),
    ] {
        let response = dispatch(&mgr, id, AggregatorMethod::RefreshServer { server_id: name.into() }).await;
        assert_eq!(response.id, id);
        assert!(matches!(
            response.body,
            AggregatorResult::ServerRefresh { outcome } if outcome == expected
        ));
    }

    let listed = dispatch(&mgr, 13, AggregatorMethod::ListServers).await;
    let AggregatorResult::Servers { servers } = listed.body else {
        panic!("expected Servers");
    };
    assert_eq!(servers.len(), 2);
    assert!(servers
        .iter()
        .any(|server| server.name == "configured" && server.enabled));
    assert!(servers
        .iter()
        .any(|server| server.name == "disabled" && !server.enabled));
}

#[tokio::test]
async fn shutdown_acknowledges_even_on_the_spawned_handler_path() {
    let mgr = manager(vec![http_def("github")]);
    let resp = dispatch(&mgr, 15, AggregatorMethod::Shutdown).await;
    assert!(matches!(resp.body, AggregatorResult::Ok { ok: true }));
}

// ── CLI contract ───────────────────────────────────────────────────
//
// capsem-process spawns this binary with both guard flags; `capsem_guard::install`
// only runs when the pair is present, so the pair has to survive parsing.

#[test]
fn guard_flags_parse_as_a_pair() {
    let args = Args::parse_from([
        "capsem-mcp-aggregator",
        "--parent-pid",
        "4242",
        "--lock-path",
        "/tmp/agg.lock",
    ]);
    assert_eq!(args.parent_pid, Some(4242));
    assert_eq!(args.lock_path.unwrap().to_str().unwrap(), "/tmp/agg.lock");
}

#[test]
fn guard_flags_parse_without_granting_readiness_authority() {
    let args = Args::parse_from(["capsem-mcp-aggregator"]);
    assert_eq!(args.parent_pid, None);
    assert_eq!(args.lock_path, None);
}
