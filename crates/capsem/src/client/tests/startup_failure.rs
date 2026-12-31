use super::*;

/// "No such file or directory" sent people to the socket, not to the file
/// that stopped the service.
#[tokio::test]
async fn an_unreachable_service_is_reported_with_the_reason_it_failed_to_start() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("service.sock");
    let client = ServiceAdminClient::new(socket.clone(), false);
    assert_eq!(running_line(&socket, false), "Running:   false");

    capsem_foundation::startup_failure::record(dir.path(), "registry is unreadable");
    let error = client.connect_with_timeout(ConnectMode::FailFast).await.unwrap_err();
    assert!(error.to_string().contains("registry is unreadable"), "{error}");
    assert!(running_line(&socket, false).contains("registry is unreadable"));
    assert_eq!(running_line(&socket, true), "Running:   true");
}
