//! Tests for `client` (extracted from inline `mod tests`).

use super::*;
use capsem_api::VmAction;

mod startup_failure;

/// Shared with every command's tests that talk to the service.
pub(crate) mod fake_service;

struct EnvGuard {
    key: &'static str,
    prev: Option<String>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let prev = std::env::var(key).ok();
        std::env::set_var(key, value);
        Self { key, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

// -- validate_id ----------------------------------------------------------

#[test]
fn validate_id_normal() {
    assert!(validate_id("vm-abc123").is_ok());
}

#[test]
fn validate_id_with_dots_no_traversal() {
    assert!(validate_id("vm.abc.123").is_ok());
}

#[test]
fn validate_id_uuid_style() {
    assert!(validate_id("550e8400-e29b-41d4-a716-446655440000").is_ok());
}

#[test]
fn validate_id_rejects_empty() {
    let err = validate_id("").unwrap_err();
    assert!(err.to_string().contains("cannot be empty"), "{}", err);
}

#[test]
fn validate_id_rejects_slash() {
    assert!(validate_id("../etc/passwd").is_err());
}

#[test]
fn validate_id_rejects_backslash() {
    assert!(validate_id("..\\windows\\system32").is_err());
}

#[test]
fn validate_id_rejects_dotdot() {
    assert!(validate_id("..").is_err());
}

#[test]
fn validate_id_rejects_traversal_in_middle() {
    assert!(validate_id("foo/../bar").is_err());
}

#[test]
fn validate_id_rejects_null_byte() {
    assert!(validate_id("vm\0evil").is_err());
}

#[test]
fn validate_id_rejects_absolute_path() {
    assert!(validate_id("/tmp/evil").is_err());
}

// -- parse_env_vars -------------------------------------------------------

#[test]
fn parse_env_vars_empty() {
    assert_eq!(parse_env_vars(&[]).unwrap(), None);
}

#[test]
fn parse_env_vars_single() {
    let vars = vec!["FOO=bar".to_string()];
    let map = parse_env_vars(&vars).unwrap().unwrap();
    assert_eq!(map.len(), 1);
    assert_eq!(map.get("FOO").unwrap(), "bar");
}

#[test]
fn parse_env_vars_multiple() {
    let vars = vec!["A=1".to_string(), "B=2".to_string()];
    let map = parse_env_vars(&vars).unwrap().unwrap();
    assert_eq!(map.len(), 2);
    assert_eq!(map.get("A").unwrap(), "1");
    assert_eq!(map.get("B").unwrap(), "2");
}

#[test]
fn parse_env_vars_value_with_equals() {
    let vars = vec!["URL=http://host?a=1&b=2".to_string()];
    let map = parse_env_vars(&vars).unwrap().unwrap();
    assert_eq!(map.get("URL").unwrap(), "http://host?a=1&b=2");
}

#[test]
fn parse_env_vars_empty_value() {
    let vars = vec!["EMPTY=".to_string()];
    let map = parse_env_vars(&vars).unwrap().unwrap();
    assert_eq!(map.get("EMPTY").unwrap(), "");
}

#[test]
fn parse_env_vars_missing_equals() {
    let vars = vec!["NOVAL".to_string()];
    let err = parse_env_vars(&vars).unwrap_err();
    assert!(err.to_string().contains("KEY=VALUE"));
}

#[test]
fn parse_env_vars_second_entry_invalid() {
    let vars = vec!["OK=1".to_string(), "BAD".to_string()];
    assert!(parse_env_vars(&vars).is_err());
}

// -- ApiResponse ordering -------------------------------------------------

#[test]
fn api_response_ok_variant() {
    let json = r#"{"id":"vm-1","name":"code-vm1","status":"Running","persistent":true,"can_resume":false,"available_actions":["pause","stop","fork","delete"]}"#;
    let resp: ApiResponse<ProvisionResponse> = serde_json::from_str(json).unwrap();
    let result = resp.into_result().unwrap();
    assert_eq!(result.id, "vm-1");
    assert_eq!(result.name, "code-vm1");
    assert_eq!(result.status, VmLifecycleState::Running);
    assert!(result.persistent);
    assert!(!result.can_resume);
    assert_eq!(
        result.available_actions,
        vec![VmAction::Pause, VmAction::Stop, VmAction::Fork, VmAction::Delete]
    );
}

#[test]
fn api_response_err_variant() {
    let json = r#"{"error":"sandbox not found"}"#;
    let resp: ApiResponse<ProvisionResponse> = serde_json::from_str(json).unwrap();
    let err = resp.into_result().unwrap_err();
    assert!(err.to_string().contains("sandbox not found"));
}

#[test]
fn api_response_ok_tried_first() {
    // A response with an "error" field alongside valid fields should
    // still parse as Ok if the Ok type matches first.
    #[derive(Serialize, Deserialize, Debug)]
    struct HasError {
        error: String,
        extra: String,
    }
    let json = r#"{"error":"not-really","extra":"data"}"#;
    let resp: ApiResponse<HasError> = serde_json::from_str(json).unwrap();
    // Since Ok is tried first and HasError has both fields, it should match Ok
    match resp {
        ApiResponse::Ok(v) => {
            assert_eq!(v.error, "not-really");
            assert_eq!(v.extra, "data");
        }
        ApiResponse::Err(_) => panic!("should have parsed as Ok"),
    }
}

#[test]
fn update_status_response_parses_service_contract() {
    let json = r#"{
        "checked_at": 1718444400,
        "channel_url": "https://release.capsem.org/health.json",
        "channel_hash": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "validation_status": "valid",
        "stale": false,
        "binary": {
            "current": "1.3.1782582155",
            "latest": "1.3.1782600000",
            "update_available": true,
            "state": "update_available",
            "compatibility": "compatible"
        },
        "assets": {
            "current": "2026.0627.1",
            "latest": "2026.0628.1",
            "update_available": true,
            "state": "update_available",
            "compatibility": "compatible"
        },
        "images": {
            "blocked_reason": "requires binary 1.4.0 or newer",
            "update_available": false,
            "state": "not_published",
            "compatibility": "not_applicable"
        },
        "supply_chain": {
            "manifest": {
                "origin": "update",
                "source": "https://release.capsem.org/assets/stable/manifest.json",
                "path": "/Users/example/.capsem/assets/manifest.json",
                "blake3": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            },
            "channel_index": {
                "url": "https://release.capsem.org/health.json",
                "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            },
            "host_sbom": {
                "name": "host_sbom",
                "format": "spdx_json_2_3",
                "scope": "host_binaries",
                "generator": "cargo-sbom",
                "release_artifact": "capsem-sbom.spdx.json",
                "workflow": ".github/workflows/release.yaml"
            },
            "vm_obom": {
                "name": "vm_obom",
                "format": "cyclonedx-obom.v1",
                "scope": "base_image",
                "generator": "cdxgen",
                "workflow": ".github/workflows/release-assets.yaml"
            },
            "attestations": [
                {
                    "name": "github_attestations_host",
                    "scope": "host_binaries",
                    "generator": "gh attestation",
                    "workflow": ".github/workflows/release.yaml"
                },
                {
                    "name": "github_attestations_vm_assets",
                    "scope": "vm_assets",
                    "generator": "gh attestation",
                    "workflow": ".github/workflows/release-assets.yaml"
                }
            ]
        }
    }"#;

    let status: UpdateStatusResponse = serde_json::from_str(json).unwrap();

    assert_eq!(status.checked_at, Some(1718444400));
    assert_eq!(
        status.channel_url.as_deref(),
        Some("https://release.capsem.org/health.json")
    );
    assert_eq!(
        status.channel_hash.as_deref(),
        Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
    );
    assert_eq!(status.validation_status, Some(capsem_api::ValidationStatus::Valid));
    assert_eq!(status.validation_error, None);
    assert!(!status.stale);
    assert_eq!(status.binary.state, UpdateTrackState::UpdateAvailable);
    assert_eq!(status.binary.compatibility, UpdateCompatibilityState::Compatible);
    assert_eq!(status.assets.current.as_deref(), Some("2026.0627.1"));
    assert_eq!(
        status.images.blocked_reason.as_deref(),
        Some("requires binary 1.4.0 or newer")
    );
    assert_eq!(status.images.compatibility, UpdateCompatibilityState::NotApplicable);
    assert_eq!(status.supply_chain.manifest.origin.as_deref(), Some("update"));
    assert_eq!(
        status.supply_chain.channel_index.sha256.as_deref(),
        status.channel_hash.as_deref()
    );
    assert_eq!(
        status.supply_chain.host_sbom.release_artifact.as_deref(),
        Some("capsem-sbom.spdx.json")
    );
    assert_eq!(status.supply_chain.vm_obom.name, "vm_obom");
    assert_eq!(status.supply_chain.vm_obom.route, None);
    assert!(status
        .supply_chain
        .attestations
        .iter()
        .any(|reference| reference.name == "github_attestations_host"));
}

#[test]
fn api_response_err_only_when_ok_fails() {
    // When the JSON only has "error" and the Ok type needs "id",
    // serde falls through to Err variant.
    let json = r#"{"error":"vm not found"}"#;
    let resp: ApiResponse<ProvisionResponse> = serde_json::from_str(json).unwrap();
    assert!(resp.into_result().is_err());
}

#[test]
fn api_response_empty_error() {
    let json = r#"{"error":""}"#;
    let resp: ApiResponse<ProvisionResponse> = serde_json::from_str(json).unwrap();
    assert!(resp.into_result().is_err());
}

// -- Serde round-trips ----------------------------------------------------

#[test]
fn provision_request_serde() {
    let req = ProvisionRequest {
        name: Some("test".into()),
        ram_mb: Some(4096),
        cpus: Some(4),
        persistent: true,
        env: None,
        from: None,
        container: None,
        ..Default::default()
    };
    let json = serde_json::to_string(&req).unwrap();
    let req2: ProvisionRequest = serde_json::from_str(&json).unwrap();
    assert_eq!(req2.name, Some("test".into()));
    assert_eq!(req2.ram_mb, Some(4096));
    assert!(req2.persistent);
    assert!(req2.env.is_none());
}

#[test]
fn provision_request_with_env() {
    let mut env = HashMap::new();
    env.insert("FOO".into(), "bar".into());
    let req = ProvisionRequest {
        name: Some("test".into()),
        ram_mb: Some(2048),
        cpus: Some(2),
        persistent: true,
        env: Some(env),
        from: None,
        container: None,
        ..Default::default()
    };
    let json = serde_json::to_string(&req).unwrap();
    assert!(json.contains("FOO"));
    let req2: ProvisionRequest = serde_json::from_str(&json).unwrap();
    assert_eq!(req2.env.as_ref().unwrap().get("FOO").unwrap(), "bar");
}

#[test]
fn provision_request_env_omitted_when_none() {
    let req = ProvisionRequest {
        name: None,
        ram_mb: Some(2048),
        cpus: Some(2),
        persistent: false,
        env: None,
        from: None,
        container: None,
        ..Default::default()
    };
    let json = serde_json::to_string(&req).unwrap();
    assert!(!json.contains("env"));
}

/// Resources left unset are left out, so the service applies its defaults.
#[test]
fn provision_request_omits_unset_resources_for_the_service_defaults() {
    let req = ProvisionRequest {
        name: None,
        ram_mb: None,
        cpus: None,
        persistent: false,
        env: None,
        from: None,
        container: None,
        ..Default::default()
    };
    let json = serde_json::to_value(&req).unwrap();
    assert!(json.get("ram_mb").is_none() && json.get("cpus").is_none(), "{json}");
}

#[test]
fn provision_request_with_from() {
    let req = ProvisionRequest {
        name: None,
        ram_mb: Some(2048),
        cpus: Some(2),
        persistent: false,
        env: None,
        from: Some("my-sandbox".into()),
        container: None,
        ..Default::default()
    };
    let json = serde_json::to_string(&req).unwrap();
    assert!(json.contains("my-sandbox"));
    let req2: ProvisionRequest = serde_json::from_str(&json).unwrap();
    assert_eq!(req2.from, Some("my-sandbox".into()));
}

#[test]
fn provision_request_from_omitted_when_none() {
    let req = ProvisionRequest {
        name: None,
        ram_mb: Some(2048),
        cpus: Some(2),
        persistent: false,
        env: None,
        from: None,
        container: None,
        ..Default::default()
    };
    let json = serde_json::to_string(&req).unwrap();
    assert!(!json.contains("from"));
}

#[test]
fn list_response_empty_serde() {
    let resp = ListResponse { sandboxes: vec![] };
    let json = serde_json::to_string(&resp).unwrap();
    // Wire format uses "sandboxes" key
    assert!(json.contains("sandboxes"));
    let resp2: ListResponse = serde_json::from_str(&json).unwrap();
    assert!(resp2.sandboxes.is_empty());
}

#[test]
fn list_response_with_entries() {
    let resp = ListResponse {
        sandboxes: vec![
            SessionInfo {
                id: "vm-1".into(),
                name: None,
                pid: 100,
                status: VmLifecycleState::Running,
                persistent: false,
                ram_mb: Some(2048),
                cpus: Some(2),
                version: Some("0.16.1".into()),
                forked_from: None,
                description: None,
                created_at: None,
                uptime_secs: Some(3600),
                total_input_tokens: None,
                total_output_tokens: None,
                total_estimated_cost: None,
                total_tool_calls: None,
                total_requests: None,
                allowed_requests: None,
                denied_requests: None,
                total_file_events: None,
                model_call_count: None,
                last_error: None,
                can_resume: false,
                resume_blocked_reason: None,
                ..SessionInfo::new(String::new(), 0, VmLifecycleState::Running, false)
            },
            SessionInfo {
                id: "mydev".into(),
                name: Some("mydev".into()),
                pid: 0,
                status: VmLifecycleState::Stopped,
                persistent: true,
                ram_mb: Some(4096),
                cpus: Some(4),
                version: None,
                forked_from: None,
                description: None,
                created_at: None,
                uptime_secs: None,
                total_input_tokens: None,
                total_output_tokens: None,
                total_estimated_cost: None,
                total_tool_calls: None,
                total_requests: None,
                allowed_requests: None,
                denied_requests: None,
                total_file_events: None,
                model_call_count: None,
                last_error: None,
                can_resume: true,
                resume_blocked_reason: None,
                ..SessionInfo::new(String::new(), 0, VmLifecycleState::Stopped, true)
            },
        ],
    };
    let json = serde_json::to_string(&resp).unwrap();
    let resp2: ListResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(resp2.sandboxes.len(), 2);
    assert_eq!(resp2.sandboxes[0].id, "vm-1");
    assert!(!resp2.sandboxes[0].persistent);
    assert_eq!(resp2.sandboxes[1].id, "mydev");
    assert!(resp2.sandboxes[1].persistent);
}

#[test]
fn list_response_as_api_response() {
    // The List endpoint should use ApiResponse wrapping
    let json = r#"{"sandboxes":[]}"#;
    let resp: ApiResponse<ListResponse> = serde_json::from_str(json).unwrap();
    let list = resp.into_result().unwrap();
    assert!(list.sandboxes.is_empty());
}

#[test]
fn list_response_error_as_api_response() {
    let json = r#"{"error":"service unavailable"}"#;
    let resp: ApiResponse<ListResponse> = serde_json::from_str(json).unwrap();
    let err = resp.into_result().unwrap_err();
    assert!(err.to_string().contains("service unavailable"));
}

#[test]
fn exec_request_serde() {
    let req = ExecRequest {
        command: "ls -la".into(),
        timeout_secs: Some(30),
        target: Some(capsem_api::ExecTarget::Vm),
    };
    let json = serde_json::to_string(&req).unwrap();
    let req2: ExecRequest = serde_json::from_str(&json).unwrap();
    assert_eq!(req2.command, "ls -la");
    assert_eq!(req2.timeout_secs, Some(30));
    assert_eq!(req2.target, Some(capsem_api::ExecTarget::Vm));
}

#[test]
fn exec_response_serde() {
    let resp = ExecResponse {
        stdout: "hello\n".into(),
        stderr: "".into(),
        exit_code: 0,
        truncated: false,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let resp2: ExecResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(resp2.stdout.decode().unwrap(), b"hello\n");
    assert_eq!(resp2.exit_code, 0);
}

#[test]
fn exec_response_nonzero_exit() {
    let resp = ExecResponse {
        stdout: "".into(),
        stderr: "not found\n".into(),
        exit_code: 127,
        truncated: false,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let resp2: ExecResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(resp2.exit_code, 127);
    assert_eq!(resp2.stderr.decode().unwrap(), b"not found\n");
}

#[test]
fn exec_response_negative_exit_code() {
    let resp = ExecResponse {
        stdout: "".into(),
        stderr: "killed".into(),
        exit_code: -1,
        truncated: false,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let resp2: ExecResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(resp2.exit_code, -1);
}

#[test]
fn exec_response_signal_exit_code() {
    // SIGKILL = 137 in Docker-style convention
    let resp = ExecResponse {
        stdout: "".into(),
        stderr: "".into(),
        exit_code: 137,
        truncated: false,
    };
    assert_eq!(resp.exit_code, 137);
}

#[test]
fn fork_request_serde() {
    let req = ForkRequest {
        name: "my-img".into(),
        expected: None,
        description: Some("test image".into()),
        labels: Some(HashMap::from([("suite".into(), "eval".into())])),
    };
    let json = serde_json::to_string(&req).unwrap();
    let req2: ForkRequest = serde_json::from_str(&json).unwrap();
    assert_eq!(req2.name, "my-img");
    assert_eq!(req2.description, Some("test image".into()));
    assert_eq!(req2.labels, Some(HashMap::from([("suite".into(), "eval".into())])));
}

#[test]
fn fork_request_description_omitted_when_none() {
    let req = ForkRequest {
        name: "img".into(),
        expected: None,
        description: None,
        labels: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    assert!(!json.contains("description"));
    assert!(!json.contains("labels"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap(),
        serde_json::json!({"name":"img"})
    );
}

#[test]
fn purge_response_serde() {
    let resp = PurgeResponse {
        purged: 5,
        persistent_purged: 2,
        ephemeral_purged: 3,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let resp2: PurgeResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(resp2.purged, 5);
    assert_eq!(resp2.persistent_purged, 2);
    assert_eq!(resp2.ephemeral_purged, 3);
}

#[test]
fn run_request_serde() {
    let mut env = HashMap::new();
    env.insert("KEY".into(), "val".into());
    let req = RunRequest {
        command: "echo hi".into(),
        timeout_secs: Some(60),
        ram_mb: Some(1024),
        cpus: Some(1),
        env: Some(env),
        environment: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    let req2: RunRequest = serde_json::from_str(&json).unwrap();
    assert_eq!(req2.command, "echo hi");
    assert_eq!(req2.timeout_secs, Some(60));
    assert_eq!((req2.ram_mb, req2.cpus), (Some(1024), Some(1)));
    assert_eq!(req2.env.unwrap().get("KEY").unwrap(), "val");
}

#[test]
fn run_request_env_omitted_when_none() {
    let req = RunRequest {
        command: "ls".into(),
        timeout_secs: None,
        ram_mb: None,
        cpus: None,
        env: None,
        environment: None,
    };
    let json = serde_json::to_string(&req).unwrap();
    assert!(!json.contains("timeout_secs"));
    assert!(!json.contains("env"));
    assert!(
        !json.contains("ram_mb") && !json.contains("cpus"),
        "unset resources are the service default"
    );
}

#[test]
fn logs_response_serde() {
    let resp = LogsResponse {
        logs: "boot log".into(),
        serial_logs: Some("serial output".into()),
        process_logs: None,
    };
    let json = serde_json::to_string(&resp).unwrap();
    let resp2: LogsResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(resp2.logs, "boot log");
    assert_eq!(resp2.serial_logs, Some("serial output".into()));
    assert!(resp2.process_logs.is_none());
}

#[test]
fn session_info_defaults() {
    // Missing optional fields should deserialize with defaults
    let json = r#"{"id":"vm-1","pid":0, "available_actions": [],"status":"Running"}"#;
    let info: SessionInfo = serde_json::from_str(json).unwrap();
    assert_eq!(info.id, "vm-1");
    assert!(!info.persistent);
    assert!(info.ram_mb.is_none());
    assert!(info.cpus.is_none());
    assert!(info.version.is_none());
    assert!(info.name.is_none());
    assert!(info.created_at.is_none());
    assert!(info.uptime_secs.is_none());
    assert!(info.total_input_tokens.is_none());
    assert!(info.total_estimated_cost.is_none());
}

// -- connect_with_timeout : ConnectMode contract -------------------------
//
// Regression guards for the `capsem doctor` "Service manager started
// capsem but socket not ready" bug. FailFast must exit immediately when
// the socket doesn't exist; AwaitStartup must wait inside the 5s poll
// budget for a just-starting service to bind.

#[tokio::test]
async fn connect_fail_fast_errors_immediately_on_missing_socket() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("ghost.sock");
    let client = ServiceAdminClient::new(sock.clone(), false);

    let start = std::time::Instant::now();
    let err = client.connect_with_timeout(ConnectMode::FailFast).await.unwrap_err();
    let elapsed = start.elapsed();

    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "FailFast should short-circuit, not wait the poll budget (took {elapsed:?})"
    );
    let msg = format!("{err:#}");
    assert!(
        msg.contains("socket") || msg.contains(&*sock.display().to_string()),
        "error should mention the socket or path, got {msg}"
    );
}

#[tokio::test]
async fn connect_rejects_an_invalid_socket_path_without_retrying() {
    let socket = std::path::PathBuf::from(format!("/{}", "x".repeat(256)));
    let client = ServiceAdminClient::new(socket.clone(), false);
    for mode in [ConnectMode::FailFast, ConnectMode::AwaitStartup] {
        let error = tokio::time::timeout(std::time::Duration::from_millis(250), client.connect_with_timeout(mode))
            .await
            .expect("a permanent invalid socket path must not consume the startup retry budget")
            .unwrap_err();
        assert!(error.to_string().contains(&socket.display().to_string()));
    }
}

#[tokio::test]
async fn connect_await_startup_waits_for_late_binder() {
    use tokio::net::UnixListener;

    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("late.sock");
    let sock_for_bind = sock.clone();

    // Bind AFTER a delay -- simulates a service that was just
    // started and hasn't yet called UnixListener::bind.
    let binder = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        UnixListener::bind(&sock_for_bind).unwrap()
    });

    let client = ServiceAdminClient::new(sock.clone(), false);
    let stream = client
        .connect_with_timeout(ConnectMode::AwaitStartup)
        .await
        .expect("AwaitStartup must see the late bind within the 5s budget");
    drop(stream);

    // Keep the listener alive until after the connect returned
    // (otherwise the Drop could race with accept).
    drop(binder.await.unwrap());
}

#[tokio::test]
async fn connect_await_startup_eventually_times_out() {
    // Nothing ever binds -- AwaitStartup must still return a
    // timeout error, not hang. Use a short override timeout so
    // the test completes in under a second.
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("never.sock");
    let client = ServiceAdminClient::new(sock.clone(), false);

    let start = std::time::Instant::now();
    let err = client
        .connect_with_timeout_for_test(ConnectMode::AwaitStartup, std::time::Duration::from_millis(300))
        .await
        .unwrap_err();
    let elapsed = start.elapsed();

    assert!(
        elapsed >= std::time::Duration::from_millis(250),
        "should have polled until ~timeout, got {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "should not exceed budget by much, got {elapsed:?}"
    );
    let msg = format!("{err:#}");
    assert!(
        msg.contains("timed out") || msg.contains("timeout"),
        "expected timeout error, got: {msg}"
    );
}

#[test]
fn request_does_not_auto_launch_after_explicit_stop_marker() {
    let _lock = crate::lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let _run = EnvGuard::set("CAPSEM_RUN_DIR", run_dir.to_str().unwrap());

    std::fs::write(service_install::explicit_stop_marker_path(), b"stopped\n").unwrap();
    let client = GatewayClient::new(run_dir.join("missing.sock"), true);
    let err = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(client.get::<serde_json::Value>("/status"))
        .unwrap_err();
    let msg = format!("{err:#}");

    assert!(
        msg.contains("explicitly stopped"),
        "request should respect explicit stop marker, got: {msg}"
    );
    assert!(
        msg.contains("capsem start"),
        "error should name the explicit recovery command, got: {msg}"
    );
}

#[test]
fn isolated_direct_spawn_uses_an_ephemeral_gateway_port() {
    let paths = paths::CapsemPaths {
        service_bin: PathBuf::from("/opt/capsem/bin/capsem-service"),
        process_bin: PathBuf::from("/opt/capsem/bin/capsem-process"),
        ledger_bin: PathBuf::from("/opt/capsem/bin/capsem-ledger"),
        proxy_bin: PathBuf::from("/opt/capsem/bin/capsem-proxy"),
        gateway_bin: PathBuf::from("/opt/capsem/bin/capsem-gateway"),
        tray_bin: PathBuf::from("/opt/capsem/bin/capsem-tray"),
        assets_dir: PathBuf::from("/opt/capsem/assets"),
    };
    let args = direct_spawn_service_args(&paths, true, DirectServiceLifetime::Persistent);
    let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();

    assert!(
        args.windows(2).any(|pair| pair == ["--gateway-port", "0"]),
        "isolated service must not collide with an installed gateway: {args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--proxy-binary", "/opt/capsem/bin/capsem-proxy"]),
        "direct service must use its sibling confined proxy: {args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--ledger-binary", "/opt/capsem/bin/capsem-ledger"]),
        "direct service must use its sibling confined ledger: {args:?}"
    );
}

#[test]
fn bounded_direct_spawn_exits_with_its_one_shot_cli_parent() {
    let paths = paths::CapsemPaths {
        service_bin: PathBuf::from("/opt/capsem/bin/capsem-service"),
        process_bin: PathBuf::from("/opt/capsem/bin/capsem-process"),
        ledger_bin: PathBuf::from("/opt/capsem/bin/capsem-ledger"),
        proxy_bin: PathBuf::from("/opt/capsem/bin/capsem-proxy"),
        gateway_bin: PathBuf::from("/opt/capsem/bin/capsem-gateway"),
        tray_bin: PathBuf::from("/opt/capsem/bin/capsem-tray"),
        assets_dir: PathBuf::from("/opt/capsem/assets"),
    };
    let args = direct_spawn_service_args(&paths, true, DirectServiceLifetime::BoundToCommand);
    let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let expected_parent = std::process::id().to_string();

    assert!(
        args.windows(2)
            .any(|pair| pair == ["--parent-pid", expected_parent.as_str()]),
        "one-shot direct service must die with its CLI parent: {args:?}"
    );
}

#[tokio::test]
async fn bounded_direct_request_reaps_its_owned_service_and_socket_on_error() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("service.sock");
    std::fs::write(&socket, b"stale socket sentinel").unwrap();

    let mut command = tokio::process::Command::new("/bin/sleep");
    command.arg("300").kill_on_drop(true);
    let child = command.spawn().unwrap();
    let child_pid = child.id().unwrap();

    let client =
        ServiceAdminClient::with_direct_service_lifetime(socket.clone(), true, DirectServiceLifetime::BoundToCommand);
    *client.owned_direct_service.lock().await = Some(child);

    let error = client
        .finish_direct_request::<()>(Err(anyhow::anyhow!("request failed")))
        .await
        .unwrap_err();

    assert_eq!(format!("{error:#}"), "request failed");
    assert!(!socket.exists(), "the owned stale socket must be removed");
    assert_eq!(
        capsem_foundation::unix::process::probe(
            capsem_foundation::unix::process::ProcessId::try_from(child_pid).unwrap(),
        )
        .unwrap(),
        capsem_foundation::unix::process::ProcessState::Gone,
        "the exact direct child must be reaped before the request returns",
    );
}

#[test]
fn ordinary_direct_spawn_preserves_the_installed_gateway_port_contract() {
    let paths = paths::CapsemPaths {
        service_bin: PathBuf::from("/opt/capsem/bin/capsem-service"),
        process_bin: PathBuf::from("/opt/capsem/bin/capsem-process"),
        ledger_bin: PathBuf::from("/opt/capsem/bin/capsem-ledger"),
        proxy_bin: PathBuf::from("/opt/capsem/bin/capsem-proxy"),
        gateway_bin: PathBuf::from("/opt/capsem/bin/capsem-gateway"),
        tray_bin: PathBuf::from("/opt/capsem/bin/capsem-tray"),
        assets_dir: PathBuf::from("/opt/capsem/assets"),
    };
    let args = direct_spawn_service_args(&paths, false, DirectServiceLifetime::Persistent);
    let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();

    assert!(
        !args.iter().any(|arg| arg == "--gateway-port"),
        "ordinary installs retain the configured/default gateway port: {args:?}"
    );
    assert!(
        !args.iter().any(|arg| arg == "--parent-pid"),
        "persistent direct services must not die with one CLI invocation: {args:?}"
    );
}

// ── Exec truncation notice ─────────────────────────────────────────

#[test]
fn a_complete_result_prints_no_truncation_notice() {
    let resp = ExecResponse {
        stdout: "total 42\n".into(),
        stderr: String::new().into(),
        exit_code: 0,
        truncated: false,
    };

    assert_eq!(resp.truncation_notice(), None);
}

#[test]
fn a_capped_result_warns_that_output_is_a_prefix() {
    let resp = ExecResponse {
        stdout: "first chunk".into(),
        stderr: String::new().into(),
        exit_code: 0,
        truncated: true,
    };

    let notice = resp.truncation_notice().expect("capped results warn");
    assert!(notice.contains("capture limit"), "{notice}");
    assert!(
        !notice.contains("MiB"),
        "the limit lives in capsem-process; restating it here invites drift: {notice}"
    );
}

#[test]
fn a_response_without_truncation_decodes_as_complete() {
    let resp: ExecResponse = serde_json::from_str(
        r#"{"stdout":{"encoding":"utf8","data":"ok"},"stderr":{"encoding":"utf8","data":""},"exit_code":0}"#,
    )
    .unwrap();

    assert!(!resp.truncated);
    assert_eq!(resp.truncation_notice(), None);
}

#[test]
fn the_truncation_flag_survives_a_response_roundtrip() {
    let resp = ExecResponse {
        stdout: "prefix".into(),
        stderr: String::new().into(),
        exit_code: 0,
        truncated: true,
    };

    let back: ExecResponse = serde_json::from_str(&serde_json::to_string(&resp).unwrap()).unwrap();

    assert!(back.truncated);
    assert!(back.truncation_notice().is_some());
}
