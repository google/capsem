//! Admission for blocking VM launches and exclusive hypervisor operations.

use std::collections::HashMap;
use std::sync::Mutex;

mod vm_locks;
pub use vm_locks::{IdleGuard, SharedGuard, StartGuard};

/// Apple VZ cannot overlap a restore with any sibling VM's lifecycle edge.
/// KVM VMs are independent.
#[cfg_attr(not(target_os = "macos"), derive(Default))]
struct ExclusiveStarts(bool);

#[cfg(target_os = "macos")]
impl Default for ExclusiveStarts {
    fn default() -> Self {
        Self(true)
    }
}

#[derive(Default)]
pub struct VmLifecycle {
    pub vz: tokio::sync::RwLock<()>,
    vms: vm_locks::VmLocks,
    exclusive_starts: ExclusiveStarts,
    admission: Mutex<Admission>,
    launches_finished: tokio::sync::Notify,
}

impl VmLifecycle {
    pub fn starts_are_exclusive(&self) -> bool {
        self.exclusive_starts.0
    }

    /// Strong reference count of `id`'s per-VM lock entry, used by binary
    /// integration tests to wait deterministically until an operation queues.
    #[doc(hidden)]
    pub fn vm_lock_strong_count(&self, id: &str) -> usize {
        self.vms.strong_count(id)
    }
}

struct StartingSlot {
    name: Option<String>,
    generation: Option<uuid::Uuid>,
}

#[derive(Default)]
struct Admission {
    launching: usize,
    restarting: bool,
    /// VMs being launched that may not be registered yet, by id, with the
    /// name a new persistent VM is about to take and its spawn generation.
    starting: HashMap<String, StartingSlot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotDenied {
    /// The same VM is already being launched.
    Id(String),
    Name(String),
    Full(usize),
}

impl std::fmt::Display for SlotDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Id(id) => write!(f, "sandbox \"{id}\" is already starting"),
            Self::Name(name) => write!(f, "persistent VM \"{name}\" already exists: it is being created"),
            Self::Full(limit) => write!(f, "maximum number of concurrent VMs reached ({limit})"),
        }
    }
}

impl std::error::Error for SlotDenied {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartDenied {
    LaunchInProgress,
    ActiveVms,
    AlreadyRequested,
}

impl std::fmt::Display for RestartDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::LaunchInProgress => "a VM launch is in progress",
            Self::ActiveVms => "stop all active VMs before restarting the service",
            Self::AlreadyRequested => "service restart has already been requested",
        })
    }
}

impl std::error::Error for RestartDenied {}

impl VmLifecycle {
    pub fn check_accepting_launches(&self) -> Result<(), RestartDenied> {
        if self.admission.lock().unwrap().restarting {
            return Err(RestartDenied::AlreadyRequested);
        }
        Ok(())
    }

    /// Seal admission before observing children for service-wide teardown.
    /// Existing workers keep their permits until registration is published.
    pub fn begin_shutdown(&self) {
        self.admission.lock().unwrap().restarting = true;
    }

    pub async fn wait_for_launches(&self) {
        loop {
            let finished = self.launches_finished.notified();
            tokio::pin!(finished);
            finished.as_mut().enable();
            if self.admission.lock().unwrap().launching == 0 {
                return;
            }
            finished.await;
        }
    }

    /// Keep this permit in the blocking worker through instance registration.
    /// It must not live only in the HTTP future, which can be cancelled.
    pub fn admit(&self) -> Result<LaunchPermit<'_>, RestartDenied> {
        let mut admission = self.admission.lock().unwrap();
        if admission.restarting {
            return Err(RestartDenied::AlreadyRequested);
        }
        admission.launching += 1;
        drop(admission);
        Ok(LaunchPermit(self))
    }

    /// Claim a place for one launch, and its name when it creates a persistent
    /// VM. A check alone let two launches at once pass it together, take the
    /// same name and exceed `limit`. `running` lists the registered
    /// instances; hold the slot until the VM is one of them.
    pub fn reserve_slot(
        &self,
        id: &str,
        name: Option<&str>,
        limit: usize,
        running: impl FnOnce() -> Vec<String>,
    ) -> Result<LaunchSlot<'_>, SlotDenied> {
        self.reserve_slot_for_generation(id, None, name, limit, || {
            running().into_iter().map(|id| (id, None)).collect()
        })
    }

    /// Reserve a launch slot keyed by both VM ID and spawn generation.
    ///
    /// `active` lists every VM generation that currently occupies a slot
    /// (registered instances plus evicted generations whose native process has
    /// not yet confirmed exit). Matching by `(id, generation)` prevents both
    /// double counting a launching generation once it registers or spawns and
    /// undercounting a replacement launched while an older generation still
    /// lacks exit confirmation.
    pub fn reserve_slot_for_generation(
        &self,
        id: &str,
        generation: Option<uuid::Uuid>,
        name: Option<&str>,
        limit: usize,
        active: impl FnOnce() -> Vec<(String, Option<uuid::Uuid>)>,
    ) -> Result<LaunchSlot<'_>, SlotDenied> {
        let mut admission = self.admission.lock().unwrap();
        if admission.starting.contains_key(id) {
            return Err(SlotDenied::Id(id.into()));
        }
        if let Some(name) = name {
            if admission
                .starting
                .values()
                .filter_map(|slot| slot.name.as_deref())
                .any(|taken| taken == name)
            {
                return Err(SlotDenied::Name(name.into()));
            }
        }
        let occupied = active();
        let unregistered = admission
            .starting
            .iter()
            .filter(|(starting_id, slot)| {
                !occupied.iter().any(|(active_id, active_gen)| {
                    active_id == *starting_id
                        && (slot.generation.is_none() || active_gen.is_none() || slot.generation == *active_gen)
                })
            })
            .count();
        if occupied.len() + unregistered >= limit {
            return Err(SlotDenied::Full(limit));
        }
        admission.starting.insert(
            id.into(),
            StartingSlot {
                name: name.map(str::to_owned),
                generation,
            },
        );
        drop(admission);
        Ok(LaunchSlot {
            lifecycle: self,
            id: id.into(),
        })
    }

    /// Check the instance registry while new launches are excluded. Refusal
    /// leaves admission open and does not alter any VM state.
    pub fn begin_restart(&self, has_active_vms: impl FnOnce() -> bool) -> Result<(), RestartDenied> {
        let mut admission = self.admission.lock().unwrap();
        if admission.restarting {
            return Err(RestartDenied::AlreadyRequested);
        }
        if admission.launching != 0 {
            return Err(RestartDenied::LaunchInProgress);
        }
        if has_active_vms() {
            return Err(RestartDenied::ActiveVms);
        }
        admission.restarting = true;
        drop(admission);
        Ok(())
    }
}

#[must_use = "hold the permit through VM instance registration"]
pub struct LaunchPermit<'a>(&'a VmLifecycle);

#[must_use = "hold the slot through VM instance registration"]
#[derive(Debug)]
pub struct LaunchSlot<'a> {
    lifecycle: &'a VmLifecycle,
    id: String,
}

impl Drop for LaunchSlot<'_> {
    fn drop(&mut self) {
        self.lifecycle.admission.lock().unwrap().starting.remove(&self.id);
    }
}

impl std::fmt::Debug for VmLifecycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VmLifecycle")
    }
}

impl Drop for LaunchPermit<'_> {
    fn drop(&mut self) {
        let mut admission = self.0.admission.lock().unwrap();
        admission.launching -= 1;
        let drained = admission.launching == 0;
        drop(admission);
        if drained {
            self.0.launches_finished.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests;
