//! One running VM as the service sees it: the owner process, its sockets,
//! the boot assets it booted, and how its records are removed.
use super::*;
use tokio_util::sync::CancellationToken;

/// Cancellation owned by one registered worker generation.
pub(crate) struct WorkerAuthority(CancellationToken);

/// A non-owning grant canceled when its registered generation is revoked.
#[derive(Clone)]
pub(crate) struct WorkerGrant(CancellationToken);

impl Default for WorkerAuthority {
    fn default() -> Self {
        Self(CancellationToken::new())
    }
}

impl WorkerAuthority {
    pub(crate) fn grant(&self) -> WorkerGrant {
        WorkerGrant(self.0.clone())
    }

    pub(crate) fn revoke(&self) {
        self.0.cancel();
    }
}

impl Drop for WorkerAuthority {
    fn drop(&mut self) {
        self.revoke();
    }
}

impl WorkerGrant {
    pub(crate) fn is_revoked(&self) -> bool {
        self.0.is_cancelled()
    }

    pub(crate) async fn revoked(&self) {
        self.0.cancelled().await;
    }
}

pub(crate) struct InstanceInfo {
    pub(crate) environment: Option<crate::environment_launch::EnvironmentBinding>,
    pub(crate) browser_request: Option<capsem_api::BrowserRequest>,
    /// Includes cleared requests, so an older observer cannot resurrect a URL.
    pub(crate) browser_revision: u64,
    pub(crate) credential_login: Option<capsem_api::CredentialLoginStatus>,
    pub(crate) pending_credentials: Vec<Arc<crate::credential_routes::reservations::PendingCredential>>,
    pub(crate) terminal: Option<capsem_api::TerminalSummary>,
    pub(crate) id: String,
    /// One actual spawn, never reused when an ID is resumed or replaced.
    pub(crate) generation: uuid::Uuid,
    pub(crate) authority: WorkerAuthority,
    pub(crate) upstream_policy: crate::upstream_broker::PolicyPublisher,
    pub(crate) name: String,
    pub(crate) asset_pins: BootAssetPins,
    pub(crate) pid: u32,
    pub(crate) uds_path: PathBuf,
    pub(crate) session_dir: PathBuf,
    pub(crate) ram_mb: u64,
    pub(crate) cpus: u32,
    #[allow(dead_code)]
    pub(crate) start_time: std::time::Instant,
    pub(crate) base_version: String,
    /// Whether this is a persistent (named) VM
    pub(crate) persistent: bool,
    /// Environment variables injected at boot
    #[allow(dead_code)]
    pub(crate) env: Option<std::collections::HashMap<String, String>>,
    /// Sandbox this VM was cloned from, if any
    pub(crate) forked_from: Option<String>,
    /// Key-value metadata labels attached at creation
    pub(crate) labels: Option<std::collections::HashMap<String, String>>,
}

impl InstanceInfo {
    pub(crate) fn observe_browser(&mut self, mut request: capsem_api::BrowserRequest) {
        if request.id > self.browser_revision {
            self.browser_revision = request.id;
            request.owner_generation = Some(self.generation.to_string());
            self.browser_request = Some(request);
        }
    }

    pub(crate) fn clear_browser(&mut self, request_id: u64) {
        self.browser_revision = self.browser_revision.max(request_id);
        if self
            .browser_request
            .as_ref()
            .is_some_and(|request| request.id <= request_id)
        {
            self.browser_request = None;
        }
    }
}

#[cfg(test)]
mod tests;

/// Host-only durable identity precedes launch. It is a matching fact for
/// recovery, never authority to signal a PID without live ownership proof.
#[cfg(test)]
pub(crate) fn persist_spawn_identity(session_dir: &StdPath, id: &str, generation: uuid::Uuid) -> Result<()> {
    let binding = capsem_core::managed_sessions::VmBinding::new(id.to_owned(), generation)?;
    let session = capsem_foundation::unix::contained::ContainedDir::open_root(session_dir)?;
    if let Some(previous) = capsem_core::session::read_spawn_identity(&session)? {
        anyhow::ensure!(previous.id() == id, "previous VM spawn owner changed");
        if previous != binding {
            let mut fence = capsem_core::session::spawn_owner::fence(session_dir, &previous)?;
            anyhow::ensure!(fence.confirm_exit()?, "previous native VM exit is unconfirmed");
        }
    }
    capsem_core::session::spawn_owner::prepare(session_dir, &binding, std::process::id())
}

impl ServiceState {
    pub(crate) fn native_retirements_path(&self) -> PathBuf {
        self.run_dir.join("managed-retirements")
    }

    /// Persist a new spawn generation after fencing the previous one. If the
    /// previous generation still counts against capacity, also retain its
    /// durable exit receipt and reconcile it in memory, so replacing an
    /// interrupted generation never leaks a slot.
    pub(crate) fn persist_spawn_identity(&self, session_dir: &StdPath, id: &str, generation: uuid::Uuid) -> Result<()> {
        use capsem_core::session::spawn_owner::{fence, prepare, RetirementStore};
        let binding = capsem_core::managed_sessions::VmBinding::new(id.to_owned(), generation)?;
        let session = capsem_foundation::unix::contained::ContainedDir::open_root(session_dir)?;
        if let Some(previous) = capsem_core::session::read_spawn_identity(&session)? {
            anyhow::ensure!(previous.id() == id, "previous VM spawn owner changed");
            if previous != binding {
                let mut previous_fence = fence(session_dir, &previous)?;
                anyhow::ensure!(previous_fence.confirm_exit()?, "previous native VM exit is unconfirmed");
                // A confirmed exit holds no slot: an ordinary restart must not
                // fail because another VM's cleanup holds the store lock.
                if self.retirements.is_unconfirmed(&previous) {
                    let receipts = RetirementStore::open(&self.native_retirements_path())?;
                    self.retirements
                        .confirm_fenced_exit(&previous, &mut previous_fence, &receipts)?;
                }
            }
        }
        prepare(session_dir, &binding, std::process::id())
    }

    /// Reclaim slots held by interrupted generations that have since exited
    /// and can be proven via a durable receipt or a fenced `spawn-owner.json`
    /// matching that exact generation. Invoked when admission is full or
    /// before accepting a service restart.
    pub(crate) fn reconcile_interrupted_retirements(&self) {
        use capsem_core::session::spawn_owner::{fence, RetirementStore};
        let interrupted = self.retirements.interrupted_unconfirmed_generations();
        if interrupted.is_empty() {
            return;
        }
        let receipts = match RetirementStore::open(&self.native_retirements_path()) {
            Ok(receipts) => receipts,
            Err(error) => {
                tracing::warn!(%error, "retirement store unavailable, interrupted VMs keep their slots");
                return;
            }
        };
        for (vm_id, generation) in interrupted {
            let Ok(binding) = capsem_core::managed_sessions::VmBinding::new(vm_id.clone(), generation) else {
                continue;
            };
            match self.retirements.check_and_confirm_receipt(&binding, &receipts) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => tracing::warn!(%vm_id, %error, "interrupted VM exit receipt is unreadable"),
            }
            let mut dirs = Vec::new();
            if let Some(entry) = crate::vm_lifecycle::find_persistent_entry_by_route_id(self, &vm_id) {
                dirs.push(entry.session_dir);
            }
            for candidate in [
                self.run_dir.join("persistent").join(&vm_id),
                self.run_dir.join("sessions").join(&vm_id),
            ] {
                if !dirs.contains(&candidate) {
                    dirs.push(candidate);
                }
            }
            for dir in dirs {
                let Ok(root) = capsem_foundation::unix::contained::ContainedDir::open_root(&dir) else {
                    continue;
                };
                let Ok(Some(on_disk)) = capsem_core::session::read_spawn_identity(&root) else {
                    continue;
                };
                if on_disk != binding {
                    continue;
                }
                let confirmed = fence(&dir, &binding).and_then(|mut generation_fence| {
                    self.retirements
                        .confirm_fenced_exit(&binding, &mut generation_fence, &receipts)
                });
                if let Err(error) = confirmed {
                    // Expected while the interrupted child is still alive.
                    tracing::debug!(%vm_id, %error, "interrupted VM keeps its slot");
                }
                break;
            }
        }
    }

    /// Preserve exact native exit before directory moves, deletion or reboot.
    /// `never_spawned` is the joined original producer's no-child authority.
    pub(crate) fn persist_native_exit(
        &self,
        session_dir: &StdPath,
        binding: &capsem_core::managed_sessions::VmBinding,
        never_spawned: bool,
    ) -> Result<()> {
        use capsem_core::session::spawn_owner::{fence, prepare, RetirementStore};
        let receipts = RetirementStore::open(&self.native_retirements_path())?;
        if self.retirements.check_and_confirm_receipt(binding, &receipts)? {
            return Ok(());
        }
        if never_spawned {
            let run = capsem_foundation::unix::contained::ContainedDir::open_root(&self.run_dir)?;
            let sessions = run.descend_or_create("sessions".as_ref(), 0o700)?;
            let root = sessions.descend_or_create(binding.id().as_ref(), 0o700)?;
            if capsem_core::session::read_spawn_identity(&root)?.is_none() {
                prepare(session_dir, binding, std::process::id())?;
            }
        }
        let mut fence = fence(session_dir, binding)?;
        self.retirements.confirm_fenced_exit(binding, &mut fence, &receipts)?;
        Ok(())
    }

    /// Remove a running instance record. The removal is the ownership token
    /// for teardown: of two callers racing to evict one VM, only one gets
    /// the record back.
    pub(crate) fn evict_instance(&self, id: &str, generation: uuid::Uuid) -> Option<InstanceInfo> {
        self.evict_instance_if(id, generation, |_| true)
    }

    /// Set the name of the running `generation` and whether it is kept.
    /// Returns its former name, or `None` once a teardown has claimed it.
    pub(crate) fn rename_instance(
        &self,
        id: &str,
        generation: uuid::Uuid,
        name: &str,
        persistent: bool,
    ) -> Option<String> {
        let mut instances = self.instances.lock().unwrap();
        let info = instances.get_mut(id).filter(|info| info.generation == generation)?;
        info.persistent = persistent;
        let former = std::mem::replace(&mut info.name, name.to_string());
        drop(instances);
        Some(former)
    }

    /// `evict_instance` for a caller that only wants a record it accepts.
    pub(crate) fn evict_instance_if(
        &self,
        id: &str,
        generation: uuid::Uuid,
        accept: impl FnOnce(&InstanceInfo) -> bool,
    ) -> Option<InstanceInfo> {
        let mut instances = self.instances.lock().unwrap();
        if !instances
            .get(id)
            .is_some_and(|info| info.generation == generation && accept(info))
        {
            return None;
        }
        let removed = instances.remove(id)?;
        drop(instances);
        removed.authority.revoke();
        self.approvals
            .retire(&capsem_core::security_engine::approval::ApprovalBinding {
                session_id: id.into(),
                generation,
            });
        self.remove_proxy_worker(id, generation);
        Some(removed)
    }

    /// Unregister a persistent VM. An absent entry is already forgotten, so
    /// nothing is written for it. Saves the registry file: call off the
    /// async worker.
    pub(crate) fn forget_persistent_entry(&self, name: &str) -> Result<()> {
        let registry = self.persistent_registry.lock().unwrap();
        if !registry.contains(name) {
            return Ok(());
        }
        registry.unregister(name)
    }
}
