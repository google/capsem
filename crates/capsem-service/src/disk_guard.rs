//! Keeps guests from filling the host disk.
//!
//! One free-space reading per check while space is plentiful. Near the
//! reserve, each running VM's session directory (workspace, system overlay
//! and session ledger) and the deleted files it still holds open are measured;
//! below it, the VM that is growing is
//! stopped the ordinary way, so a persistent VM keeps its files. The policy
//! itself is `capsem_core::host_disk`.

use super::*;
use capsem_core::host_disk::{display_bytes, next_check, Check, DiskReserve, GrowingVm, HostDiskGuard, VmGeneration};
use capsem_foundation::unix::fs::{filesystem_space, FilesystemSpace};
use std::time::{Duration, Instant};

type SpaceProbe = Box<dyn Fn(&StdPath) -> std::io::Result<FilesystemSpace> + Send + Sync>;

/// After a reading fails, how long until the next one.
const RETRY_INTERVAL: Duration = Duration::from_secs(10);
/// How long a VM owner may take to say what its deleted files still use.
const OWNER_ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// A running VM, its session directory and its owner's socket.
type RunningSession = (VmGeneration, PathBuf, PathBuf);

pub(crate) struct DiskWatch {
    guard: Mutex<HostDiskGuard>,
    space: SpaceProbe,
    /// What each VM's deleted files used when its owner last answered.
    unlinked: Mutex<HashMap<VmGeneration, u64>>,
    /// The host is below the reserve and it has been logged.
    reported_low: AtomicBool,
}

impl Default for DiskWatch {
    fn default() -> Self {
        Self::with_probe(filesystem_space)
    }
}

impl DiskWatch {
    pub(crate) fn with_probe(
        space: impl Fn(&StdPath) -> std::io::Result<FilesystemSpace> + Send + Sync + 'static,
    ) -> Self {
        Self {
            guard: Mutex::new(HostDiskGuard::default()),
            space: Box::new(space),
            unlinked: Mutex::new(HashMap::new()),
            reported_low: AtomicBool::new(false),
        }
    }
}

struct Reading {
    reserve: DiskReserve,
    space: FilesystemSpace,
    check: Check,
    stop: Option<VmToStop>,
    next: Duration,
}

enum VmToStop {
    Growing(GrowingVm),
    /// Its directories go deeper than any measurement, so it can hide growth
    /// and have a neighbour stopped in its place.
    Unmeasurable(VmGeneration),
}

impl ServiceState {
    /// Refuse to start a VM while the host is short of space. Blocking.
    pub(crate) fn ensure_disk_for_launch(&self) -> Result<()> {
        let reserve = DiskReserve::from_settings(&capsem_core::net::policy_config::load_merged_vm_settings());
        let space = match (self.disk_watch.space)(&self.run_dir) {
            Ok(space) => space,
            Err(error) => {
                // The launch reports its own I/O failures; not knowing the
                // free space is not evidence of a full disk.
                warn!(%error, "cannot read host free space before a VM launch");
                return Ok(());
            }
        };
        if !self.disk_watch.guard.lock().unwrap().refuses_launch(&reserve, space) {
            return Ok(());
        }
        Err(crate::lifecycle_readiness::SelectionRefusal(AppError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            format!(
                "not enough disk space to start a VM: {} free, and Capsem keeps {} free on the host. \
                 Delete sessions or other files, or lower the disk reserve in Settings",
                display_bytes(space.available_bytes),
                display_bytes(reserve.bytes(space.total_bytes)),
            ),
        ))
        .into())
    }

    /// Every running VM, copied so that measuring them does not hold the
    /// instance lock.
    fn running_sessions(&self) -> Vec<RunningSession> {
        let instances = self.instances.lock().unwrap();
        instances
            .values()
            .map(|vm| {
                (
                    (vm.id.clone(), vm.generation),
                    vm.session_dir.clone(),
                    vm.uds_path.clone(),
                )
            })
            .collect()
    }

    /// Bytes each VM's deleted but still open files use, which only its owner
    /// can see. An owner that does not answer in time keeps its last answer,
    /// so a busy host neither hides growth nor invents it.
    async fn unlinked_bytes(&self, sessions: &[RunningSession]) -> HashMap<VmGeneration, u64> {
        let answers = futures::future::join_all(sessions.iter().map(|(vm, _, socket)| async move {
            let request = ServiceToProcess::MeasureUnlinkedFiles { id: self.next_job_id() };
            let answer = vm_files::send_ipc_command(self, socket, request, None);
            match tokio::time::timeout(OWNER_ANSWER_TIMEOUT, answer).await {
                Ok(Ok(ProcessToService::UnlinkedFiles { bytes: Some(bytes), .. })) => Some((vm.clone(), bytes)),
                _ => {
                    tracing::debug!(id = vm.0, "a VM owner did not say what its deleted files use");
                    None
                }
            }
        }))
        .await;
        let mut known = self.disk_watch.unlinked.lock().unwrap();
        known.retain(|vm, _| sessions.iter().any(|(running, ..)| running == vm));
        known.extend(answers.into_iter().flatten());
        known.clone()
    }

    /// One reading, and the VM to stop if there is one. Blocking, on a thread
    /// of the service's runtime.
    fn read_host_disk(&self) -> std::io::Result<Reading> {
        let reserve = DiskReserve::from_settings(&capsem_core::net::policy_config::load_merged_vm_settings());
        let space = (self.disk_watch.space)(&self.run_dir)?;
        let check = self.disk_watch.guard.lock().unwrap().observe(&reserve, space);
        let mut stop = None;
        let started = Instant::now();
        if check.measure {
            let mut measured = Vec::new();
            let mut unmeasurable = None;
            let sessions = self.running_sessions();
            let unlinked = tokio::runtime::Handle::current().block_on(self.unlinked_bytes(&sessions));
            for (vm, dir, _) in sessions {
                match capsem_core::session::watched_disk_usage_bytes(&dir) {
                    Some(bytes) => {
                        let unlinked = unlinked.get(&vm).copied().unwrap_or(0);
                        measured.push((vm, bytes.saturating_add(unlinked)));
                    }
                    None => unmeasurable = Some(vm),
                }
            }
            stop = match unmeasurable.filter(|_| check.below_reserve) {
                Some(vm) => Some(VmToStop::Unmeasurable(vm)),
                None => self
                    .disk_watch
                    .guard
                    .lock()
                    .unwrap()
                    .judge(check.below_reserve, &measured, Instant::now())
                    .map(VmToStop::Growing),
            };
        }
        Ok(Reading {
            reserve,
            space,
            check,
            stop,
            next: next_check(check, started.elapsed()),
        })
    }
}

/// Check once, stopping a VM if one is filling the disk. Returns how long to
/// wait before the next check.
pub(crate) async fn check_host_disk(state: &Arc<ServiceState>) -> Duration {
    let reading = match state.off_worker(|state| state.read_host_disk()).await {
        Ok(Ok(reading)) => reading,
        Ok(Err(error)) => {
            warn!(%error, "cannot read host free space");
            return RETRY_INTERVAL;
        }
        Err(error) => {
            warn!(error = %error.body.error, "host free-space check failed");
            return RETRY_INTERVAL;
        }
    };
    let was_low = state
        .disk_watch
        .reported_low
        .swap(reading.check.below_reserve, Ordering::AcqRel);
    if reading.check.below_reserve && !was_low {
        warn!(
            available_bytes = reading.space.available_bytes,
            reserve_bytes = reading.reserve.bytes(reading.space.total_bytes),
            "host free space is below the reserve: new VMs are refused and a VM that keeps growing will be stopped"
        );
    }
    if let Some(stop) = &reading.stop {
        let (vm, reason) = match stop {
            VmToStop::Growing(growing) => (&growing.vm, growing_reason(&reading, growing)),
            VmToStop::Unmeasurable(vm) => (vm, unmeasurable_reason(&reading)),
        };
        stop_vm(state, vm, &reason).await;
    }
    reading.next
}

fn growing_reason(reading: &Reading, growing: &GrowingVm) -> String {
    format!(
        "Stopped to protect the host disk: this VM grew by {} in {} s while only {} was free (Capsem keeps {} free)",
        display_bytes(growing.grown_bytes),
        growing.over.as_secs().max(1),
        display_bytes(reading.space.available_bytes),
        display_bytes(reading.reserve.bytes(reading.space.total_bytes)),
    )
}

fn unmeasurable_reason(reading: &Reading) -> String {
    format!(
        "Stopped to protect the host disk: this VM has folders nested too deeply to measure, while only {} was free \
         (Capsem keeps {} free)",
        display_bytes(reading.space.available_bytes),
        display_bytes(reading.reserve.bytes(reading.space.total_bytes)),
    )
}

async fn stop_vm(state: &Arc<ServiceState>, (id, generation): &VmGeneration, reason: &str) {
    warn!(id, reason, "stopping a VM to protect the host disk");
    let stopped = vm_lifecycle::stop_vm_process(state, id, ShutdownMode::Retain, Some(*generation), Some(reason)).await;
    let finished = match stopped {
        Ok(Some((_, true, _))) => {
            let id = id.clone();
            let reason = reason.to_string();
            state
                .off_worker(move |state| state.record_stop_reason(&id, &reason))
                .await
        }
        // An ephemeral VM owns nothing once stopped, as with `capsem stop`.
        Ok(Some((session_dir, false, _))) => state
            .off_worker(move |state| state.delete_session_dir(&session_dir))
            .await
            .and_then(|deleted| {
                deleted.map_err(|error| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")))
            }),
        // It ended on its own first.
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    if let Err(error) = finished {
        error!(id, error = %error.body.error, "failed to finish stopping a VM to protect the host disk");
    }
}

impl ServiceState {
    /// Keep `reason` as a stopped persistent VM's status until it runs again.
    fn record_stop_reason(&self, id: &str, reason: &str) {
        let mut registry = self.persistent_registry.lock().unwrap();
        let name = registry
            .list()
            .find(|entry| persistent_entry_vm_id(entry) == id)
            .map(|entry| entry.name.clone());
        let Some(entry) = name.and_then(|name| registry.get_mut(&name)) else {
            return;
        };
        if entry.defunct || self.instances.lock().unwrap().contains_key(id) {
            return;
        }
        entry.last_error = Some(reason.to_string());
        if let Err(error) = registry.save() {
            error!(id, %error, "failed to save why the VM was stopped");
        }
    }
}

/// Watch the host disk for as long as the service runs.
pub(crate) fn start(state: Arc<ServiceState>) {
    tokio::spawn(async move {
        loop {
            let next = check_host_disk(&state).await;
            tokio::time::sleep(next).await;
        }
    });
}

#[cfg(test)]
mod tests;
