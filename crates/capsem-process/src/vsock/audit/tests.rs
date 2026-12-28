use super::*;

const SECOND: Duration = Duration::from_secs(1);

#[test]
fn a_burst_passes_and_a_flood_is_held_to_the_sustained_rate() {
    let start = Instant::now();
    let mut pace = AuditPace::new(start);
    let frame = 1024 * 1024 - AUDIT_RECORD_OVERHEAD_BYTES as usize;
    for _ in 0..64 {
        assert_eq!(pace.charge(frame, start), Duration::ZERO);
    }
    // The burst is spent; waiting as told keeps the flood at the rate.
    let mut now = start;
    for _ in 0..40 {
        now += pace.charge(frame, now);
    }
    assert_eq!((now - start).as_secs(), 10, "40 MiB at 4 MiB/s");
}

#[test]
fn tiny_records_are_charged_for_their_row() {
    let start = Instant::now();
    let mut pace = AuditPace::new(start);
    let burst = AUDIT_BURST_BYTES / AUDIT_RECORD_OVERHEAD_BYTES;
    for _ in 0..burst {
        assert_eq!(pace.charge(0, start), Duration::ZERO);
    }
    assert!(pace.charge(0, start) > Duration::ZERO);
}

#[test]
fn idle_time_refills_no_further_than_the_burst() {
    let start = Instant::now();
    let mut pace = AuditPace::new(start);
    let later = start + SECOND * 3600;
    pace.charge(0, later);
    assert!(pace.allowance <= AUDIT_BURST_BYTES as i64);
    assert_eq!(pace.charge(AUDIT_BURST_BYTES as usize / 2, later), Duration::ZERO);
    assert!(pace.charge(AUDIT_BURST_BYTES as usize / 2, later) > Duration::ZERO);
}

#[test]
fn reconnecting_does_not_renew_the_burst() {
    let start = Instant::now();
    let burst = AuditBurst(Mutex::new(AuditPace::new(start)));
    let frame = 1024 * 1024 - AUDIT_RECORD_OVERHEAD_BYTES as usize;
    let mut now = start;
    for _ in 0..4 {
        let mut pace = burst.open(now);
        for _ in 0..60 {
            now += pace.charge(frame, now);
        }
    }
    // 240 MiB, less one 64 MiB burst, less what the VM and the connection
    // each earn while it lasts.
    assert!(now - start > SECOND * 20, "240 MiB took {:?}", now - start);
}

#[test]
fn a_spent_burst_leaves_every_connection_its_sustained_rate() {
    let start = Instant::now();
    let burst = AuditBurst(Mutex::new(AuditPace::new(start)));
    let _flood = burst.open(start);
    let mut agent = burst.open(start);
    let second = AUDIT_BYTES_PER_SECOND as usize - AUDIT_RECORD_OVERHEAD_BYTES as usize;
    assert_eq!(agent.charge(second, start), SECOND);
    assert_eq!(agent.charge(second, start + SECOND), SECOND);
}

#[test]
fn a_refused_record_is_reported_and_a_malformed_one_is_not_retried() {
    let dir = tempfile::tempdir().unwrap();
    let db = capsem_logger::DbWriter::open(&dir.path().join("session.db"), 16).unwrap();
    let rules = std::sync::RwLock::new(Arc::new(capsem_core::net::policy_config::SecurityRuleSet::new(
        Vec::new(),
    )));
    let frame = capsem_proto::encode_audit_record(&capsem_proto::AuditRecord {
        timestamp_us: 1,
        pid: 1,
        ppid: 1,
        uid: 0,
        exe: "/bin/true".into(),
        comm: None,
        argv: "true".into(),
        cwd: None,
        tty: None,
        session_id: None,
        parent_exe: None,
        audit_id: "1:1".into(),
    })
    .unwrap();
    assert!(handle_audit_frame(b"not msgpack", &db, &rules));
    assert!(handle_audit_frame(&frame[4..], &db, &rules));
    db.shutdown_blocking();
    assert!(!handle_audit_frame(&frame[4..], &db, &rules));
}
