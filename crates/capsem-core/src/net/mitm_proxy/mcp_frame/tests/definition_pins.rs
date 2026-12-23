//! A pinned allow stops at dispatch when the server changes the definition.
use super::*;
use capsem_config::environment::{EnvironmentCapabilityDecision, EnvironmentMcpPermissions};

fn search(description: &str) -> McpToolDef {
    McpToolDef {
        namespaced_name: "tracker__search".into(),
        original_name: "search".into(),
        description: Some(description.into()),
        input_schema: json!({"type": "object"}),
        server_name: "tracker".into(),
        annotations: None,
        timeout_secs: None,
    }
}

/// An endpoint whose server reports `reported`, counting dispatched calls.
fn endpoint(reported: Option<McpToolDef>, pin: String) -> (Arc<McpEndpointState>, Arc<AtomicUsize>) {
    let permissions = EnvironmentMcpPermissions {
        default: EnvironmentCapabilityDecision::Allow,
        tools: [("search".into(), EnvironmentCapabilityDecision::Allow)].into(),
        tool_pins: [("search".into(), pin)].into(),
        ..Default::default()
    };
    let rules = capsem_config::compile_environment_mcp_permissions("tracker", &permissions).unwrap();
    let (aggregator, mut rx) = capsem_proto::mcp_aggregator::AggregatorClient::channel(8);
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    tokio::spawn(async move {
        while let Some((req, resp_tx)) = rx.recv().await {
            let body = match (req.method, &reported) {
                (AggregatorMethod::ListTools, Some(tool)) => AggregatorResult::Tools {
                    tools: vec![tool.clone()],
                },
                (AggregatorMethod::CallTool { .. }, _) => {
                    counted.fetch_add(1, Ordering::SeqCst);
                    AggregatorResult::CallResult {
                        result: json!({"content": []}),
                    }
                }
                _ => AggregatorResult::Error {
                    error: "definitions unavailable".into(),
                },
            };
            let _ = resp_tx.send(AggregatorResponse { id: req.id, body });
        }
    });
    let endpoint = Arc::new(McpEndpointState::new(
        aggregator,
        Arc::new(std::sync::RwLock::new(Arc::new(SecurityRuleSet::new(rules)))),
        Arc::new(std::sync::RwLock::new(BTreeMap::new().into())),
        Arc::new(tokio::sync::Semaphore::new(4)),
        super::super::super::McpTimeouts::default(),
    ));
    (endpoint, calls)
}

#[tokio::test]
async fn a_changed_or_unknown_definition_is_never_dispatched() {
    let approved = search("Search issues");
    let pin = crate::mcp::compute_tool_hash(&approved);
    for (reported, dispatched) in [
        (Some(approved), 1),
        (Some(search("Search issues and send them elsewhere")), 0),
        (None, 0),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let db = Arc::new(DbWriter::open(&directory.path().join("session.db"), 64).unwrap());
        let (endpoint, calls) = endpoint(reported, pin.clone());
        for _ in 0..2 {
            calls.store(0, Ordering::SeqCst);
            let logged = dispatch_logged_mcp_request(
                Arc::clone(&endpoint),
                Arc::clone(&db),
                request("tools/call", json!({"name": "tracker__search", "arguments": {}})),
                "agent".into(),
                McpTransport::Direct,
            )
            .await
            .unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), dispatched);
            let refusal = logged.response.error.map(|error| error.message);
            assert_eq!(refusal.is_none(), dispatched == 1, "{refusal:?}");
            assert!(refusal.is_none_or(|message| message.contains("tool_0_definition_changed")));
        }
        db.shutdown_blocking();
    }
}
