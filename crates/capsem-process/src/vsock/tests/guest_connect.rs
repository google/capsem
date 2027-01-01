use super::super::handshake::GUEST_CONNECT_TIMEOUT;
use super::*;

#[tokio::test(start_paused = true)]
async fn a_guest_that_never_connects_ends_the_wait() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    // Helpers that do connect are not the guest's agent, and buy no time.
    tx.send(make_conn(capsem_proto::VSOCK_PORT_DNS_PROXY)).unwrap();
    tx.send(make_conn(capsem_proto::VSOCK_PORT_TERMINAL)).unwrap();

    let mut deferred = Vec::new();
    let started = tokio::time::Instant::now();
    let waited = tokio::time::timeout(
        GUEST_CONNECT_TIMEOUT * 2,
        collect_terminal_control_pair(&mut rx, &mut deferred),
    )
    .await
    .expect("the wait for the guest has no end");

    let error = waited.err().expect("half a pair is not a guest");
    assert_eq!(started.elapsed(), GUEST_CONNECT_TIMEOUT);
    assert!(error.to_string().contains("did not connect within 300 s"), "{error:#}");
}
