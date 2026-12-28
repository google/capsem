use super::*;
use std::ffi::OsString;
use std::path::PathBuf;

fn os(s: &str) -> OsString {
    OsString::from(s)
}

#[test]
fn direct_binary_no_vm_id_no_action() {
    let binary = PathBuf::from("/Applications/Capsem.app/Contents/MacOS/capsem-app");
    let (program, args) = build_launch_invocation(Some(&binary), None, None);
    assert_eq!(program, binary.as_os_str());
    assert!(args.is_empty(), "no deep-link args expected, got {args:?}");
}

#[test]
fn direct_binary_connects_to_vm() {
    let binary = PathBuf::from("/Applications/Capsem.app/Contents/MacOS/capsem-app");
    let (program, args) = build_launch_invocation(Some(&binary), Some("vm-123"), None);
    assert_eq!(program, binary.as_os_str());
    assert_eq!(args, vec![os("--connect"), os("vm-123")]);
}

#[test]
fn direct_binary_with_action_requires_vm_id() {
    let binary = PathBuf::from("/Applications/Capsem.app/Contents/MacOS/capsem-app");
    let (program, args) = build_launch_invocation(Some(&binary), Some("vm-42"), Some("save"));
    assert_eq!(program, binary.as_os_str());
    assert_eq!(args, vec![os("--connect"), os("vm-42"), os("--action"), os("save")]);
}

#[test]
fn fallback_open_no_args_when_no_deep_link() {
    // Without vm_id/action, `open -a Capsem` is enough -- no `--args`.
    // Appending `--args` with nothing after it would still work but is
    // unnecessary noise.
    let (program, args) = build_launch_invocation(None, None, None);
    assert_eq!(program, os("open"));
    assert_eq!(args, vec![os("-a"), os("Capsem")]);
}

#[test]
fn fallback_open_forwards_vm_id() {
    // Regression guard: the pre-refactor launch_ui added `--args` only
    // when vm_id was Some, and launch_ui_action always added `--args`.
    // Check both paths go through one helper with consistent behavior.
    let (program, args) = build_launch_invocation(None, Some("vm-9"), None);
    assert_eq!(program, os("open"));
    assert_eq!(
        args,
        vec![os("-a"), os("Capsem"), os("--args"), os("--connect"), os("vm-9")]
    );
}

#[test]
fn fallback_open_forwards_vm_id_and_action() {
    let (program, args) = build_launch_invocation(None, Some("vm-9"), Some("fork"));
    assert_eq!(program, os("open"));
    assert_eq!(
        args,
        vec![
            os("-a"),
            os("Capsem"),
            os("--args"),
            os("--connect"),
            os("vm-9"),
            os("--action"),
            os("fork"),
        ]
    );
}

#[test]
fn start_service_invocation_uses_resolved_capsem_binary() {
    let binary = PathBuf::from("/usr/local/bin/capsem");
    let (program, args) = build_start_service_invocation(Some(&binary));
    assert_eq!(program, binary.as_os_str());
    assert_eq!(args, vec![os("start")]);
}

#[test]
fn start_service_invocation_falls_back_to_path_lookup() {
    let (program, args) = build_start_service_invocation(None);
    assert_eq!(program, os("capsem"));
    assert_eq!(args, vec![os("start")]);
}

/// A client for a port nothing listens on, as after the gateway died.
fn dead_gateway() -> GatewayClient {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    GatewayClient::new(port, "token".into())
}

#[tokio::test]
async fn a_dead_gateway_is_reported_even_when_its_files_remain() {
    // The port and token files outlive a killed gateway, so finding them
    // again proves nothing.
    let mut client = dead_gateway();
    let result = poll(&mut client, async { Ok(dead_gateway()) }).await;
    assert!(matches!(result, PollResult::Unavailable(_)));
}

#[tokio::test]
async fn a_restarted_gateway_answers_in_the_same_poll() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let _ = socket.read(&mut [0u8; 4096]).await;
            let body = r#"{"service":"running","vm_count":0,"vms":[]}"#;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close";
            let reply = format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let mut client = dead_gateway();
    let result = poll(&mut client, async { Ok(GatewayClient::new(port, "token".into())) }).await;
    assert!(matches!(result, PollResult::Status(_)));
    assert_eq!(client.port(), port);
}

#[test]
fn a_new_session_needs_no_session_to_open() {
    let (_, args) = build_launch_invocation(None, None, Some("new"));
    assert_eq!(
        args,
        vec![os("-a"), os("Capsem"), os("--args"), os("--action"), os("new")]
    );
}
