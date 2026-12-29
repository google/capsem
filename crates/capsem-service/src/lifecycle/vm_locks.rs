//! Which VM operations may overlap.
//!
//! A start used to hold `VmLifecycle::vz` exclusively, so starts ran one at a
//! time. Apple's Virtualization.framework needs that; KVM does not. Off macOS
//! a start therefore shares `vz` and is exclusive on its own VM only. Every
//! other operation takes, on each VM it touches, the shared side it already
//! took on `vz`: two operations on one VM exclude each other exactly as they
//! did, and only operations on different VMs may now overlap.
//!
//! Order: VM locks sorted by canonical ID (deduplicated), then `vz`. Nothing
//! waits for a VM lock while it holds `vz`, so a queued operation does not
//! hold the service-wide lock.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::VmLifecycle;

const INITIAL_PRUNE_THRESHOLD: usize = 64;

struct VmLockTable {
    entries: HashMap<String, Weak<RwLock<()>>>,
    next_prune_at: usize,
    ops_since_prune: usize,
}

impl Default for VmLockTable {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            next_prune_at: INITIAL_PRUNE_THRESHOLD,
            ops_since_prune: 0,
        }
    }
}

impl VmLockTable {
    fn prune(&mut self) {
        self.entries.retain(|_, lock| lock.strong_count() > 0);
        self.next_prune_at = (self.entries.len().saturating_mul(2)).max(INITIAL_PRUNE_THRESHOLD);
        self.ops_since_prune = 0;
        if self.entries.capacity() > self.next_prune_at.saturating_mul(4) {
            self.entries.shrink_to(self.next_prune_at);
        }
    }
}

/// Locks live as long as someone holds or awaits them. Dead entries are pruned
/// both when the table grows past `next_prune_at` and after `next_prune_at`
/// lookups, so steady-state traffic reclaims dead entries left by a burst
/// without scanning on every insert.
#[derive(Default)]
pub(super) struct VmLocks(Mutex<VmLockTable>);

impl VmLocks {
    fn of(&self, id: &str) -> Arc<RwLock<()>> {
        let mut table = self.0.lock().unwrap();
        table.ops_since_prune = table.ops_since_prune.saturating_add(1);
        if table.ops_since_prune >= table.next_prune_at {
            table.prune();
        }
        if let Some(lock) = table.entries.get(id).and_then(Weak::upgrade) {
            return lock;
        }
        if table.entries.len() >= table.next_prune_at {
            table.prune();
        }
        let lock = Arc::new(RwLock::new(()));
        table.entries.insert(id.to_owned(), Arc::downgrade(&lock));
        lock
    }

    pub(super) fn strong_count(&self, id: &str) -> usize {
        self.0.lock().unwrap().entries.get(id).map_or(0, Weak::strong_count)
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.lock().unwrap().entries.len()
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.0.lock().unwrap().entries.capacity()
    }

    #[cfg(test)]
    pub(super) fn prune_threshold(&self) -> usize {
        self.0.lock().unwrap().next_prune_at
    }
}

/// Exclusive authority to start one VM.
#[must_use = "hold the guard until the VM is ready"]
pub struct StartGuard<'a> {
    _exclusive: Option<RwLockWriteGuard<'a, ()>>,
    _shared: Option<RwLockReadGuard<'a, ()>>,
    _vm: Option<OwnedRwLockWriteGuard<()>>,
}

/// Shared authority over the VMs an operation touches: none of them starts,
/// and no checkpoint or deletion runs, while it is held.
#[must_use = "hold the guard for the whole operation"]
pub struct SharedGuard<'a> {
    _vz: RwLockReadGuard<'a, ()>,
    _vms: Vec<OwnedRwLockReadGuard<()>>,
    locked_ids: Option<Vec<String>>,
}

impl SharedGuard<'_> {
    /// Canonical VM IDs locked by this guard off macOS.
    /// Returns `None` on macOS, where holding the shared `vz` lock excludes
    /// exclusive starts (`vz.write()`).
    pub fn locked_ids(&self) -> Option<&[String]> {
        self.locked_ids.as_deref()
    }
}

/// Proof that no start of one VM is in progress.
#[must_use = "hold the guard while touching the VM's files"]
pub struct IdleGuard {
    _vm: Option<OwnedRwLockReadGuard<()>>,
}

impl VmLifecycle {
    pub async fn start(&self, id: &str) -> StartGuard<'_> {
        if self.exclusive_starts.0 {
            return StartGuard {
                _exclusive: Some(self.vz.write().await),
                _shared: None,
                _vm: None,
            };
        }
        let vm = self.vms.of(id).write_owned().await;
        StartGuard {
            _exclusive: None,
            _shared: Some(self.vz.read().await),
            _vm: Some(vm),
        }
    }

    pub async fn share(&self, ids: &[&str]) -> SharedGuard<'_> {
        let mut vms = Vec::new();
        let locked_ids = if self.exclusive_starts.0 {
            None
        } else {
            let mut ids = ids.to_vec();
            ids.sort_unstable();
            ids.dedup();
            for &id in &ids {
                vms.push(self.vms.of(id).read_owned().await);
            }
            Some(ids.into_iter().map(str::to_owned).collect())
        };
        SharedGuard {
            _vz: self.vz.read().await,
            _vms: vms,
            locked_ids,
        }
    }

    /// For sweeps over every VM, which must skip a VM being started rather
    /// than wait for it: its start and its reaper own its files.
    pub fn try_idle(&self, id: &str) -> Option<IdleGuard> {
        if self.exclusive_starts.0 {
            return Some(IdleGuard { _vm: None });
        }
        let vm = self.vms.of(id).try_read_owned().ok()?;
        Some(IdleGuard { _vm: Some(vm) })
    }

    #[cfg(test)]
    pub(super) fn with_exclusive_starts() -> Self {
        Self {
            exclusive_starts: super::ExclusiveStarts(true),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests;
