use anyhow::Result;
#[cfg(test)]
use capsem_proto::HostToGuest;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{oneshot, Notify};
mod file_read;
mod snapshot;
pub(crate) use file_read::FileReadState;
pub(crate) use snapshot::{snapshot_transition, with_quiescence};

pub(crate) struct JobStore {
    pub(crate) publisher: Arc<capsem_core::container::publish::Publisher>,
    pub(crate) jobs: Mutex<HashMap<u64, oneshot::Sender<JobResult>>>,
    /// Frozen clones awaiting their coordinator-owned copy result.
    pub(crate) clone_completions: Mutex<HashMap<u64, oneshot::Sender<Result<u64, String>>>>,
    /// Active exec jobs keyed by id, each with captured stdout and a notifier
    /// the EXEC-port reader thread fires after depositing captured bytes.
    pub(crate) active_execs: Mutex<HashMap<u64, ActiveExec>>,
    pub(crate) sandbox_mcps: crate::sandbox_mcp::Jobs,
    pub(crate) credential_login: crate::credential_login::LoginInbox,
    /// In-flight explicit file operations keyed by service job id. The guest
    /// response only carries enough context for reads; writes need the original
    /// path, size and bounded content preview for the security-event ledger row.
    pub(crate) active_file_ops: Mutex<HashMap<u64, ActiveFileOp>>,
    pub(crate) file_memory: Arc<tokio::sync::Semaphore>,
    pub(crate) snapshot_transition: Mutex<Option<snapshot::Waiter>>,
    /// Held across one quiescence sequence. The transition has room for a
    /// single waiter, so a fork and a suspend overlapping would each take
    /// the other's freeze acknowledgement.
    pub(crate) quiescence: tokio::sync::Mutex<()>,
    /// Pending-ack map for the control bridge's reliability layer:
    /// every ackable HostToGuest (Exec / FileWrite / FileRead /
    /// FileDelete) we write goes here keyed by `id`. The agent sends
    /// `GuestToHost::Ack { id }` immediately on receipt; the bridge
    /// removes the entry. On rekey we replay every entry still in the
    /// map. Lives on `JobStore` so IPC handlers can also remove entries
    /// once no caller is still waiting (for example quick file-operation
    /// watchdog exhaustion), keeping the map bounded even when the agent
    /// never acks. See `vsock.rs::setup_vsock` for the bridge end and
    /// `ipc.rs::handle_ipc_connection` for the IPC end.
    pub(crate) pending_acks: Mutex<HashMap<u64, crate::guest_control::Prepared>>,
    /// Correlation ids for reliable control operations that target an
    /// existing job id. They occupy the upper half so ordinary service job
    /// ids and cancellation acknowledgements cannot replace each other.
    pub(crate) next_control_id: std::sync::atomic::AtomicU64,
    /// Fired when the guest reports `GuestToHost::ShutdownComplete`. The
    /// `Shutdown` IPC handler waits on it (bounded) before stopping the VM,
    /// so a clean shutdown costs the shell's exit time, not a fixed timer.
    /// `Notify` keeps a permit, so a report that lands before the wait
    /// starts is not lost.
    pub(crate) shutdown_complete: Notify,
    /// Whether the guest's control connection is up, so a stop can tell a guest
    /// that is still saving its files from one that will never answer.
    pub(crate) guest_connected: std::sync::atomic::AtomicBool,
    /// This VM's network cables; set with the seat the service asks them on,
    /// absent in fixtures that never bind one.
    pub(crate) cables: std::sync::OnceLock<Arc<crate::cables::Cables>>,
    /// The socket the service asks for a cable's guest stream on.
    pub(crate) cable_seat: std::sync::OnceLock<std::path::PathBuf>,
}

/// State for an in-flight exec. `deposited` is notified once by the
/// EXEC-port reader thread after it has written `captured` under the
/// active_execs lock; ExecDone uses it to distinguish "empty stdout" from
/// "deposit still in flight" without sleeping unconditionally.
pub(crate) struct ActiveExec {
    pub(crate) cancellation: Arc<tokio_util::sync::CancellationToken>,
    pub(crate) started_at: Instant,
    pub(crate) event_id: Option<capsem_core::security_engine::SecurityEventId>,
    pub(crate) captured: Vec<u8>,
    pub(crate) captured_stderr: Vec<u8>,
    /// Bytes the guest actually wrote, which exceeds `captured.len()` when the
    /// output was capped. Telemetry reports this so `stdout_bytes` stays the
    /// real volume rather than the retained slice.
    pub(crate) total_bytes: u64,
    pub(crate) stderr_bytes: u64,
    /// Lane lengths the buffered result stops at, when the guest wrote more
    /// than one result carries; `None` returns every retained byte. See
    /// `vsock::exec_output::ExecCapture::response_cut`.
    pub(crate) response_cut: Option<(usize, usize)>,
    /// Bounded stdin queue exists before the guest opens its exec VSOCK, so a
    /// client may send immediately after the stream-start acknowledgement.
    /// Its capacity is the service's stdin credit window.
    pub(crate) input_tx: tokio::sync::mpsc::Sender<capsem_proto::ExecInputFrame>,
    pub(crate) input_rx: Option<tokio::sync::mpsc::Receiver<capsem_proto::ExecInputFrame>>,
    pub(crate) deposited: Arc<Notify>,
    pub(crate) stream: Option<tokio::sync::mpsc::Sender<capsem_proto::ipc::ProcessToService>>,
    /// Only the original structured caller receives its verified wait phases.
    pub(crate) approval_progress: Option<tokio::sync::mpsc::Sender<capsem_proto::ipc::ProcessToService>>,
    pub(crate) completion_started: bool,
    pub(crate) output_error: Option<String>,
}

impl ActiveExec {
    pub(crate) fn new() -> Self {
        let (input_tx, input_rx) = tokio::sync::mpsc::channel(capsem_proto::EXEC_STDIN_WINDOW);
        Self {
            cancellation: Arc::new(tokio_util::sync::CancellationToken::new()),
            started_at: Instant::now(),
            event_id: None,
            captured: Vec::new(),
            captured_stderr: Vec::new(),
            total_bytes: 0,
            stderr_bytes: 0,
            response_cut: None,
            input_tx,
            input_rx: Some(input_rx),
            deposited: Arc::new(Notify::new()),
            stream: None,
            approval_progress: None,
            completion_started: false,
            output_error: None,
        }
    }
}

impl JobStore {
    pub(crate) fn cancel_execs(&self) {
        for active in self.active_execs.lock().unwrap().values() {
            active.cancellation.cancel();
        }
    }

    pub(crate) fn cancel_exec(&self, id: u64) {
        if let Some(active) = self.active_execs.lock().unwrap().get(&id) {
            active.cancellation.cancel();
        }
    }

    pub(crate) fn new() -> Self {
        Self {
            publisher: Arc::new(capsem_core::container::publish::Publisher::default()),
            jobs: Mutex::new(HashMap::new()),
            clone_completions: Mutex::new(HashMap::new()),
            active_execs: Mutex::new(HashMap::new()),
            sandbox_mcps: Default::default(),
            credential_login: Default::default(),
            active_file_ops: Mutex::new(HashMap::new()),
            file_memory: Arc::new(tokio::sync::Semaphore::new(capsem_proto::APPROVAL_HELD_BYTES_TOTAL)),
            snapshot_transition: Mutex::new(None),
            quiescence: tokio::sync::Mutex::new(()),
            pending_acks: Mutex::new(HashMap::new()),
            next_control_id: std::sync::atomic::AtomicU64::new(1_u64 << 63),
            shutdown_complete: Notify::new(),
            guest_connected: std::sync::atomic::AtomicBool::new(false),
            cables: std::sync::OnceLock::new(),
            cable_seat: std::sync::OnceLock::new(),
        }
    }

    /// Wait for the guest's `ShutdownComplete`, at most `bound`. Returns
    /// whether it arrived; the caller stops the VM either way.
    pub(crate) async fn wait_shutdown_complete(&self, bound: std::time::Duration) -> bool {
        tokio::time::timeout(bound, self.shutdown_complete.notified())
            .await
            .is_ok()
    }

    /// Drain every pending job and oneshot, answering each with an Error.
    /// Called when the control-channel reader has died so callers waiting on
    /// the oneshots (see `ipc.rs` Exec/WriteFile/ReadFile handlers) get a
    /// prompt failure instead of a 30s IPC timeout.
    pub(crate) fn fail_all(&self, message: &str) {
        self.sandbox_mcps.clear();
        self.credential_login.cancel();
        self.cancel_file_reads();
        let pending: Vec<_> = self.jobs.lock().unwrap().drain().collect();
        for (_id, tx) in pending {
            capsem_core::try_send!(
                "job_fail_all",
                tx.send(JobResult::Error {
                    message: message.to_string()
                })
            );
        }
        for (_id, tx) in self.clone_completions.lock().unwrap().drain() {
            capsem_core::try_send!("clone_completion_fail_all", tx.send(Err(message.to_string())));
        }
        let snapshot = self.snapshot_transition.lock().unwrap().take();
        if let Some(snapshot) = snapshot {
            let _ = snapshot.reply.send(Err(message.to_string()));
        }
        // Wake every ExecDone handler parked on a deposit notifier. Each will
        // then observe its removed slot and complete without hanging.
        for (_, active) in self.active_execs.lock().unwrap().drain() {
            active.cancellation.cancel();
            active.deposited.notify_one();
        }
        self.active_file_ops.lock().unwrap().clear();
    }

    pub(crate) fn complete_clone(&self, id: u64, result: Result<u64, String>) -> Result<(), String> {
        let sender = self
            .clone_completions
            .lock()
            .unwrap()
            .remove(&id)
            .ok_or_else(|| format!("clone {id} is not waiting for coordinator completion"))?;
        sender
            .send(result)
            .map_err(|_| format!("clone {id} stopped before coordinator completion"))
    }
}

#[derive(Debug)]
pub(crate) struct WriteObservation {
    pub(crate) path: String,
    pub(crate) size: u64,
    pub(crate) content: String,
}

#[derive(Debug)]
pub(crate) enum ActiveFileOp {
    Write { observation: Arc<WriteObservation> },
    Read { path: String, state: Arc<FileReadState> },
}

#[derive(Debug)]
pub(crate) enum JobResult {
    Exec {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        exit_code: i32,
        /// The guest wrote more than one result carries
        /// (`MAX_EXEC_OUTPUT_BYTES`, both lanes together); `stdout` and
        /// `stderr` hold their leading bytes only. The ledger keeps more.
        truncated: bool,
    },
    WriteFile {
        success: bool,
        error: Option<String>,
    },
    ReadFile {
        data: Option<Vec<u8>>,
        error: Option<String>,
    },
    CloneState {
        result: Result<u64, String>,
    },
    Error {
        message: String,
    },
}

#[cfg(test)]
mod tests;
