use super::super::audit::AUDIT_BURST_BYTES;
use super::*;

/// The burst is the sandbox's. Were it each connection's, a program that
/// reconnects would have its events taken without a delay, for ever.
#[tokio::test]
async fn an_audit_connection_spends_the_burst_its_sandbox_shares() {
    let (grants, _coordinator) = std::os::unix::net::UnixStream::pair().unwrap();
    let grants = Arc::new(capsem_core::net::upstream_grant::UpstreamGrantClient::start(grants).unwrap());
    let rules = Arc::new(std::sync::RwLock::new(Arc::new(
        capsem_core::net::policy_config::SecurityRuleSet::new(Vec::new()),
    )));
    let jobs = Arc::new(JobStore::new());
    let db = Arc::new(capsem_logger::DbWriter::open_in_memory(16).unwrap());
    let (ipc_tx, _) = broadcast::channel(1);
    let (ctrl_tx, _instructions) = crate::control_queue::channel(1);
    let limits = AuxConnectionLimits::default();
    // No descriptor: what is under test is decided before a byte is read.
    let audit = VsockConnection::new(-1, capsem_proto::VSOCK_PORT_AUDIT, Box::new(()));
    dispatch_aux_connection(audit, &grants, &rules, &jobs, &db, &ipc_tx, &ctrl_tx, "vm", &limits);

    let now = std::time::Instant::now();
    let wait = limits.audit_burst.open(now).charge(AUDIT_BURST_BYTES as usize / 2, now);
    assert!(!wait.is_zero(), "a second connection was given a burst of its own");
}
