//! Graceful VM stop for `ServiceToProcess::Shutdown`.
//!
//! The guest is told to shut down, then the VM is stopped once the guest
//! reports `ShutdownComplete`. The report follows the guest's final `sync()`,
//! so for a sandbox whose files are kept, stopping before it loses them: a
//! guest that is still connected gets as long as a slow disk needs. A guest
//! that is gone, or whose disk is about to be deleted, is not waited for.

use super::*;
use crate::job_store::JobStore;
use crate::Shutdown;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

type SharedVm = Arc<Mutex<Box<dyn capsem_core::hypervisor::VmHandle>>>;

/// How often a wait checks that the guest is still connected.
const CONNECTION_CHECK: Duration = Duration::from_millis(100);

/// How long a stop waits for the guest.
#[derive(Clone, Copy, Debug)]
pub(super) struct Patience {
    /// For a connected guest to finish saving.
    pub(super) saving: Duration,
    /// For a guest without a connection to come back.
    pub(super) disconnected: Duration,
}

impl Patience {
    pub(super) fn for_stop(keep_files: bool) -> Self {
        let disconnected = Duration::from_secs(proto::SHUTDOWN_SILENT_SECS);
        let saving = if keep_files {
            Duration::from_secs(proto::SHUTDOWN_COMPLETE_TIMEOUT_SECS)
        } else {
            disconnected
        };
        Self { saving, disconnected }
    }
}

/// Wait for the guest's report. Returns whether it arrived.
async fn guest_reported(js: &JobStore, patience: Patience) -> bool {
    let started = Instant::now();
    let mut last_connected = started;
    loop {
        if js
            .wait_shutdown_complete(CONNECTION_CHECK.min(patience.disconnected))
            .await
        {
            return true;
        }
        if js.guest_connected.load(Ordering::Acquire) {
            last_connected = Instant::now();
        }
        if started.elapsed() >= patience.saving || last_connected.elapsed() >= patience.disconnected {
            return false;
        }
    }
}

/// Stop the VM once the guest reports it is done (bounded), drain the
/// background owners, and exit the process. Runs on its own task so the IPC
/// loop keeps answering while the guest winds down.
pub(super) fn spawn_stop_after_guest(
    js: Arc<JobStore>,
    vm: SharedVm,
    shutdown: Arc<Mutex<Shutdown>>,
    patience: Patience,
) {
    tokio::spawn(async move {
        let started = Instant::now();
        let guest_reported = guest_reported(&js, patience).await;
        let waited_ms = started.elapsed().as_millis() as u64;
        if guest_reported {
            info!(waited_ms, "guest reported shutdown complete; stopping VM");
        } else {
            warn!(
                waited_ms,
                bound_ms = patience.saving.as_millis() as u64,
                "guest did not report shutdown complete; stopping VM anyway, unsaved files may be lost"
            );
        }
        // channel-closed-ok: spawn_blocking JoinHandle and stop()'s
        // Result are best-effort cleanup tails; nothing waits on them.
        let _ = tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "macos")]
            let _ = capsem_core::hypervisor::apple_vz::run_on_main_thread(move || vm.blocking_lock().stop());
            #[cfg(not(target_os = "macos"))]
            let _ = vm.blocking_lock().stop();
        })
        .await;
        crate::drain_background_owners(&shutdown).await;
        std::process::exit(0);
    });
}

#[cfg(test)]
mod tests;
