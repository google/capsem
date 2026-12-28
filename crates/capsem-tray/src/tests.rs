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
    GatewayClient::new(port)
}

#[tokio::test]
async fn a_dead_gateway_is_reported_even_when_its_files_remain() {
    // The port and token files outlive a killed gateway, so finding them
    // again proves nothing.
    let mut client = dead_gateway();
    let result = poll(&mut client, || Ok(dead_gateway())).await;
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
            let body = menu::tests::info("running", vec![]).to_string();
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close";
            let reply = format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let mut client = dead_gateway();
    let result = poll(&mut client, || Ok(GatewayClient::new(port))).await;
    assert!(matches!(result, PollResult::Status(_)));
    assert!(client.status().await.is_ok(), "the tray keeps the gateway it found");
}

#[test]
fn a_new_session_needs_no_session_to_open() {
    let (_, args) = build_launch_invocation(None, None, Some("new"));
    assert_eq!(
        args,
        vec![os("-a"), os("Capsem"), os("--args"), os("--action"), os("new")]
    );
}

#[tokio::test(start_paused = true)]
async fn a_gateway_that_accepts_but_never_answers_is_reported() {
    // Its socket still accepts, so only a deadline tells the menu.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut client = GatewayClient::new(port);
    let answer = poll(&mut client, || Ok(GatewayClient::new(port)));
    let result = tokio::time::timeout(std::time::Duration::from_secs(120), answer).await;
    assert!(matches!(result, Ok(PollResult::Unavailable(_))));
}

#[tokio::test]
async fn the_worker_waits_for_a_gateway_then_reports_each_action() {
    let (found, requests) = gateway::tests::gateway(409, r#"{"error":"busy"}"#).await;
    let found = std::cell::RefCell::new(Some(found));
    let attempts = std::cell::Cell::new(0);
    let discover = || {
        attempts.set(attempts.get() + 1);
        // Nothing is running at first, as when the tray starts before it.
        anyhow::ensure!(attempts.get() > 1, "no gateway yet");
        found.borrow_mut().take().ok_or_else(|| anyhow::anyhow!("gone"))
    };
    let (poll_tx, results) = mpsc::channel();
    let (actions, action_rx) = tokio::sync::mpsc::channel(8);
    let id = || "vm-1".to_string();
    for action in [
        Action::Stop(id()),
        Action::Delete(id()),
        Action::Suspend(id()),
        Action::Resume(id()),
        Action::Start(id()),
    ] {
        actions.send(action).await.unwrap();
    }
    // The first failed discovery waits one interval, so one second is enough.
    let worker = async_worker(discover, 1, poll_tx, action_rx);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(4), worker).await;

    let results: Vec<_> = results.try_iter().collect();
    assert!(matches!(&results[0], PollResult::Unavailable(reason) if reason == "no gateway yet"));
    let refusals = results.iter().filter(|result| {
        matches!(result, PollResult::ActionResult(Some(message))
            if message.starts_with("Action failed") && message.ends_with("busy"))
    });
    assert_eq!(refusals.count(), 5);
    let requests = requests.lock().unwrap().join("\n");
    assert!(requests.contains("delete /vms/vm-1/delete "));
}
