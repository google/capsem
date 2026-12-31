//! The guest's process-audit relay: one framed record stream per VM, each
//! record written to the ledger and judged against the rules current now.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Sustained intake per audit connection, and how far a burst may run ahead of
/// it. A parallel build records a few thousand short command lines a second,
/// well inside the burst. Each connection has its own sustained intake, so a
/// process flooding one never holds up the guest agent's stream. The burst is
/// the VM's: reconnecting does not renew it.
const AUDIT_BYTES_PER_SECOND: u64 = 4 * 1024 * 1024;
pub(super) const AUDIT_BURST_BYTES: u64 = 64 * 1024 * 1024;
/// Row and index cost that a record has whatever its length.
const AUDIT_RECORD_OVERHEAD_BYTES: u64 = 512;
/// A record the ledger refuses is offered again before the stream is given up.
const LEDGER_RETRY_DELAY: Duration = Duration::from_millis(250);
const LEDGER_ATTEMPTS: u32 = 20;

/// Read one audit record with a bound checked before allocation.
pub(super) fn read_bounded_frame(reader: &mut impl std::io::Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut prefix = [0u8; 4];
    match reader.read_exact(&mut prefix) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_be_bytes(prefix) as usize;
    if length > capsem_proto::MAX_FRAME_SIZE as usize {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "audit frame too large",
        ));
    }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload)?;
    Ok(Some(payload))
}

/// The burst a VM's audit connections share.
pub(super) struct AuditBurst(Mutex<AuditPace>);

impl Default for AuditBurst {
    fn default() -> Self {
        Self(Mutex::new(AuditPace::new(Instant::now())))
    }
}

impl AuditBurst {
    /// Pace a new connection, giving it whatever burst the VM has left.
    pub(super) fn open(&self, now: Instant) -> AuditPace {
        let mut vm = self.0.lock().unwrap_or_else(|error| error.into_inner());
        vm.refill(now);
        AuditPace {
            allowance: std::mem::take(&mut vm.allowance),
            updated: now,
        }
    }
}

/// Paces one connection. A record over budget is delayed, never dropped: the
/// stream stops being read, vsock flow control holds the sender, and the guest
/// agent keeps its place in the kernel's audit log.
pub(super) struct AuditPace {
    /// Bytes that may still arrive without a delay; negative while in debt.
    allowance: i64,
    updated: Instant,
}

impl AuditPace {
    fn new(now: Instant) -> Self {
        Self {
            allowance: AUDIT_BURST_BYTES as i64,
            updated: now,
        }
    }

    /// Charge one record and return how long to wait before taking it.
    pub(super) fn charge(&mut self, frame_bytes: usize, now: Instant) -> Duration {
        self.refill(now);
        self.allowance -= (frame_bytes as u64 + AUDIT_RECORD_OVERHEAD_BYTES) as i64;
        Duration::from_secs_f64((-self.allowance).max(0) as f64 / AUDIT_BYTES_PER_SECOND as f64)
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.updated).as_secs_f64();
        let refill = (elapsed * AUDIT_BYTES_PER_SECOND as f64) as i64;
        self.updated = now;
        self.allowance = self.allowance.saturating_add(refill).min(AUDIT_BURST_BYTES as i64);
    }
}

/// Serve one guest audit connection: decode records until the stream ends.
///
/// Every record is on the ledger before the next is read. When the ledger
/// keeps refusing, the stream is closed rather than drained: records the host
/// cannot keep stay in the guest's audit log for the next connection.
pub(super) fn serve_audit_records(
    file: &mut impl std::io::Read,
    mut pace: AuditPace,
    db: &capsem_logger::DbWriter,
    security_rules: &std::sync::RwLock<Arc<capsem_core::net::policy_config::SecurityRuleSet>>,
) {
    while let Ok(Some(payload)) = read_bounded_frame(file) {
        std::thread::sleep(pace.charge(payload.len(), Instant::now()));
        let mut attempts = 1;
        while !handle_audit_frame(&payload, db, security_rules) {
            if attempts == LEDGER_ATTEMPTS {
                tracing::error!("audit port: ledger refused a process record; closing the stream");
                return;
            }
            attempts += 1;
            std::thread::sleep(LEDGER_RETRY_DELAY);
        }
    }
}

/// Write one audit record and evaluate it against the rules current now.
///
/// The rule set is read through the reload handle per record. The guest opens
/// the audit port exactly once at boot and streams for the life of the VM, so
/// a snapshot taken at connect time froze process-audit policy: a policy
/// edit reloaded every other rail while audit rows kept matching the rules
/// from boot until the VM restarted.
///
/// Returns whether the record is dealt with; `false` means the ledger refused
/// it and it must be offered again.
pub(super) fn handle_audit_frame(
    payload: &[u8],
    db: &capsem_logger::DbWriter,
    security_rules: &std::sync::RwLock<Arc<capsem_core::net::policy_config::SecurityRuleSet>>,
) -> bool {
    let record = match capsem_proto::decode_audit_record(payload) {
        Ok(record) => record,
        Err(error) => {
            tracing::warn!(%error, bytes = payload.len(), "audit port: malformed process record");
            return true;
        }
    };
    let rules = Arc::clone(&security_rules.read().unwrap_or_else(|e| e.into_inner()));
    let timestamp = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_micros(record.timestamp_us);
    capsem_core::security_engine::emit_process_audit_security_write_and_rules_blocking(
        db,
        &rules,
        capsem_logger::AuditEvent {
            event_id: None,
            timestamp,
            pid: record.pid,
            ppid: record.ppid,
            uid: record.uid,
            exe: record.exe,
            comm: record.comm,
            argv: record.argv,
            cwd: record.cwd,
            tty: record.tty,
            session_id: record.session_id,
            audit_id: Some(record.audit_id),
            exec_event_id: None,
            parent_exe: record.parent_exe,
            trace_id: capsem_foundation::telemetry::ambient_capsem_trace_id(),
            credential_ref: None,
        },
    )
    .is_some()
}

#[cfg(test)]
mod tests;
