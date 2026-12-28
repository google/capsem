use super::*;

/// A reload that cannot load its active policy keeps the previous policy in
/// force and says so. It used to drop the connection without a reply, which the
/// service could only report as "IPC connection closed".
#[tokio::test]
async fn failed_reload_answers_with_its_error_and_keeps_the_previous_policy() {
    let temp = tempfile::tempdir().unwrap();
    let (dispatcher, _ctrl_rx) = Dispatcher::new(temp.path());
    let rules_before = Arc::clone(&dispatcher.mcp_runtime.security_rules.read().unwrap());
    let (process_stream, service_stream) = tokio::net::UnixStream::pair().unwrap();
    let handler = dispatcher.connection(process_stream);
    let mut service_stream = service_stream.into_std().unwrap();
    let (service_tx, service_rx): (Sender<ServiceToProcess>, Receiver<ProcessToService>) =
        tokio::task::spawn_blocking(move || {
            capsem_foundation::ipc_handshake::negotiate_initiator(&mut service_stream, "capsem-service-test", "")
                .unwrap();
            channel_from_std(service_stream).unwrap()
        })
        .await
        .unwrap();

    service_tx
        .send(ServiceToProcess::ReloadConfig {
            id: 7,
            active_policy: b"id = [not toml".to_vec(),
        })
        .await
        .unwrap();
    match service_rx.recv().await.unwrap() {
        ProcessToService::ConfigReloadResult {
            id: 7,
            active_policy_digest: None,
            error: Some(error),
        } => assert!(error.contains("active_policy.toml"), "{error}"),
        other => panic!("unexpected reload reply: {other:?}"),
    }
    assert!(
        Arc::ptr_eq(&rules_before, &dispatcher.mcp_runtime.security_rules.read().unwrap()),
        "a failed reload must leave the previous rules in force"
    );
    // It also says what deleted files still use, without needing the guest.
    let mut held = std::fs::File::create(temp.path().join("held")).unwrap();
    std::fs::remove_file(temp.path().join("held")).unwrap();
    std::io::Write::write_all(&mut held, &vec![7u8; 32 << 20]).unwrap();
    held.sync_all().unwrap();
    service_tx
        .send(ServiceToProcess::MeasureUnlinkedFiles { id: 8 })
        .await
        .unwrap();
    match service_rx.recv().await.unwrap() {
        ProcessToService::UnlinkedFiles {
            id: 8,
            bytes: Some(bytes),
        } => assert!(bytes >= 32 << 20, "{bytes}"),
        other => panic!("unexpected measurement: {other:?}"),
    }
    // The connection survives the failure and keeps answering.
    service_tx.send(ServiceToProcess::Ping).await.unwrap();
    assert!(matches!(service_rx.recv().await.unwrap(), ProcessToService::Pong));
    drop(service_tx);
    handler.await.unwrap().unwrap();
}
