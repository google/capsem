use super::*;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A gateway that answers every request the same way and records the requests.
pub(crate) async fn gateway(status: u16, body: impl Into<String>) -> (GatewayClient, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = GatewayClient::new(listener.local_addr().unwrap().port());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let (seen, body) = (Arc::clone(&requests), body.into());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buffer = [0u8; 4096];
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            seen.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase());
            let head = format!("HTTP/1.1 {status} Reply\r\nContent-Type: application/json\r\nConnection: close");
            let reply = format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    (client, requests)
}

fn first(requests: &Arc<Mutex<Vec<String>>>) -> String {
    requests.lock().unwrap()[0].clone()
}

#[tokio::test]
async fn one_authenticated_request_brings_sessions_and_updates() {
    let track = serde_json::json!({
        "update_available": true, "state": "update_available", "compatibility": "compatible", "latest": "1.4.1"
    });
    let mut info = crate::menu::tests::info("running", vec![]);
    info["updates"] = crate::menu::tests::updates(track.clone(), track.clone(), track);
    let (client, requests) = gateway(200, info.to_string()).await;
    let status = client.status().await.unwrap();
    let updates = status.info.updates.unwrap();
    assert_eq!(updates.binary.latest.as_deref(), Some("1.4.1"));
    let request = first(&requests);
    assert!(request.starts_with("get /status "), "{request}");
    assert!(request.contains("authorization: bearer fixture-token"));
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn each_action_calls_its_own_route() {
    // Start and resume first ask for the session they are about to change. The
    // same reply serves both requests: only the requests matter here.
    let id = "11111111-1111-4111-8111-111111111111";
    let selection = serde_json::json!({
        "id": id, "generation": "22222222-2222-4222-8222-222222222222", "running": false, "environment": null
    });
    let ready = serde_json::json!({"selection": selection, "startup_timeout_seconds": 0}).to_string();
    for (action, expected) in [
        ("stop", "post /vms/{id}/stop "),
        ("delete", "delete /vms/{id}/delete "),
        ("suspend", "post /vms/{id}/pause "),
        ("resume", "post /vms/{id}/resume "),
        ("start", "post /vms/{id}/start "),
    ] {
        let (client, requests) = gateway(200, ready.clone()).await;
        let _ = match action {
            "stop" => client.stop_vm(id).await,
            "delete" => client.delete_vm(id).await,
            "suspend" => client.suspend_vm(id).await,
            "resume" => client.resume_vm(id).await,
            _ => client.start_vm(id).await,
        };
        let last = requests.lock().unwrap().last().unwrap().clone();
        assert!(last.starts_with(&expected.replace("{id}", id)), "{action}: {last}");
    }
}

#[tokio::test]
async fn a_refused_action_shows_the_reason_and_no_credential() {
    let body = r#"{"error":"Checkpoint incompatible\nfixture-token"}"#;
    let (client, _) = gateway(409, body).await;
    let error = client.stop_vm("vm").await.unwrap_err().to_string();
    assert!(
        error.contains("409") && error.contains("Checkpoint incompatible"),
        "{error}"
    );
    assert!(!error.contains("fixture-token") && !error.contains('\n'), "{error}");
}

#[tokio::test]
async fn a_long_error_body_does_not_fill_the_menu() {
    let long = format!(r#"{{"error":"{}"}}"#, "x".repeat(100_000));
    let (client, _) = gateway(500, long).await;
    let error = client.stop_vm("vm").await.unwrap_err().to_string();
    assert!(error.contains("500") && error.len() < 600, "{}", error.len());
}
