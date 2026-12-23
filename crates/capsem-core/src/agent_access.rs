//! Bounded service-epoch delegated authority. The ledger owns durable history;
//! it never restores this live authority after service restart.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use capsem_api::{AgentAccessScope, AgentOperation};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::managed_sessions::{
    Capability, CapabilityLease, CapabilityPurpose, CapabilityVerifier, LeaseClock, LeasePolicy,
};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("delegated capability denied")]
    Forbidden,
    #[error("delegated admission awaits durable audit")]
    Pending,
    #[error("delegated capability is closed")]
    Closed,
    #[error("delegated request intent differs from its original admission")]
    Conflict,
    #[error("delegated authority capacity exhausted")]
    Capacity,
    #[error("delegated authority unavailable")]
    Unavailable,
    #[error("invalid delegated admission")]
    Invalid,
    #[error("delegated access identity not found")]
    NotFound,
}

pub struct Registry {
    epoch: Uuid,
    inner: Arc<Mutex<Index>>,
}
struct Index {
    max_active: usize,
    max_issued: usize,
    entries: HashMap<Uuid, Entry>,
}
struct Entry {
    verifier: CapabilityVerifier,
    state: State,
}
enum State {
    Pending {
        scope: AgentAccessScope,
        duration: Duration,
        lease: CapabilityLease,
    },
    Active {
        grant: Arc<Grant>,
        duration: Duration,
    },
    Closed,
}

pub enum Reservation {
    New(Admission),
    Existing(Arc<Grant>),
}

/// A caller holds this only while durably auditing issuance. Dropping it on
/// error or cancellation closes the reservation rather than leaking authority.
pub struct Admission {
    id: Uuid,
    registry: Weak<Mutex<Index>>,
}

/// Nonsecret authenticated scope. Cancellation and finite lease remain live
/// after a handler has extracted this proof.
pub struct Grant {
    id: Uuid,
    scope: AgentAccessScope,
    lease: Mutex<CapabilityLease>,
    expires_wall_ms: u64,
    deadline: Instant,
    cancel: CancellationToken,
    /// VMs this grant launched. The service mints each ID once and never
    /// reuses it, so the ID stays bound across VM restarts while its process
    /// generation changes. Held only in memory: ownership dies with the grant.
    launched: Mutex<HashMap<String, Launch>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Launch {
    Starting,
    Settled,
}

/// Held by the launch task. Dropping it before `settle` forgets the VM.
pub struct LaunchReservation {
    grant: Arc<Grant>,
    session_id: String,
    settled: bool,
}

impl Registry {
    pub fn new(max_active: usize, max_issued: usize) -> Result<Self, Failure> {
        if max_active == 0
            || max_active > max_issued
            || max_active > capsem_proto::AGENT_ACCESS_MAX_ACTIVE
            || max_issued > capsem_proto::AGENT_ACCESS_MAX_ISSUED_PER_EPOCH
        {
            return Err(Failure::Invalid);
        }
        Ok(Self {
            epoch: capsem_crypto::uuid_v4(),
            inner: Arc::new(Mutex::new(Index {
                max_active,
                max_issued,
                entries: HashMap::new(),
            })),
        })
    }

    pub fn epoch(&self) -> Uuid {
        self.epoch
    }

    /// Sample clocks under the owning locks. Sampling before waiting for a lock
    /// can mistake concurrent request ordering for clock rollback.
    pub fn reserve(
        &self,
        id: Uuid,
        capability: &Capability,
        scope: AgentAccessScope,
        duration: Duration,
        mut sample: impl FnMut() -> Option<LeaseClock>,
    ) -> Result<Reservation, Failure> {
        if id.get_version_num() != 4
            || duration.is_zero()
            || duration > Duration::from_secs(capsem_proto::AGENT_ACCESS_MAX_LEASE_SECONDS as u64)
        {
            return Err(Failure::Invalid);
        }
        let mut index = self.inner.lock().map_err(|_| Failure::Unavailable)?;
        index.expire(&mut sample);
        if let Some(entry) = index.entries.get(&id) {
            if !entry.verifier.authenticate(id, capability) {
                return Err(Failure::Forbidden);
            }
            return match &entry.state {
                State::Pending { .. } => Err(Failure::Pending),
                State::Closed => Err(Failure::Closed),
                State::Active {
                    grant,
                    duration: original,
                } => {
                    if *original != duration || grant.scope != scope {
                        Err(Failure::Conflict)
                    } else {
                        Ok(Reservation::Existing(Arc::clone(grant)))
                    }
                }
            };
        }
        let active = index
            .entries
            .values()
            .filter(|entry| !matches!(entry.state, State::Closed))
            .count();
        if active >= index.max_active || index.entries.len() >= index.max_issued {
            return Err(Failure::Capacity);
        }
        let clock = sample().ok_or(Failure::Unavailable)?;
        let lease = LeasePolicy::new(duration)
            .map_err(|_| Failure::Invalid)?
            .issue(clock)
            .map_err(|_| Failure::Invalid)?;
        index.entries.insert(
            id,
            Entry {
                verifier: capability.verifier(id, CapabilityPurpose::DelegatedAgent),
                state: State::Pending { scope, duration, lease },
            },
        );
        drop(index);
        Ok(Reservation::New(Admission {
            id,
            registry: Arc::downgrade(&self.inner),
        }))
    }

    pub fn authenticate(
        &self,
        id: Uuid,
        capability: &Capability,
        sample: impl FnMut() -> Option<LeaseClock>,
    ) -> Result<Arc<Grant>, Failure> {
        let mut index = self.inner.lock().map_err(|_| Failure::Unavailable)?;
        let entry = index.entries.get_mut(&id).ok_or(Failure::Forbidden)?;
        if !entry.verifier.authenticate(id, capability) {
            return Err(Failure::Forbidden);
        }
        let result = match &entry.state {
            State::Active { grant, .. } if grant.is_live(sample) => Ok(Arc::clone(grant)),
            State::Active { .. } => {
                entry.state = State::Closed;
                Err(Failure::Closed)
            }
            State::Pending { .. } => Err(Failure::Pending),
            State::Closed => Err(Failure::Closed),
        };
        drop(index);
        result
    }

    /// Recognize a revoked credential only for refusal attribution. This
    /// deliberately returns no grant and cannot authorize a request.
    pub fn recognizes(&self, id: Uuid, capability: &Capability) -> Result<bool, Failure> {
        let index = self.inner.lock().map_err(|_| Failure::Unavailable)?;
        Ok(index
            .entries
            .get(&id)
            .is_some_and(|entry| entry.verifier.authenticate(id, capability)))
    }

    pub fn revoke(&self, id: Uuid) -> Result<bool, Failure> {
        let mut index = self.inner.lock().map_err(|_| Failure::Unavailable)?;
        let entry = index.entries.get_mut(&id).ok_or(Failure::NotFound)?;
        if let State::Active { grant, .. } = &entry.state {
            grant.cancel.cancel();
        }
        let changed = !matches!(entry.state, State::Closed);
        entry.state = State::Closed;
        drop(index);
        Ok(changed)
    }

    /// Who launched this VM, for audit. Not an authorization check.
    pub fn launcher(&self, session_id: &str) -> Option<Uuid> {
        let index = self.inner.lock().ok()?;
        let launcher = index.entries.iter().find_map(|(id, entry)| match &entry.state {
            State::Active { grant, .. } if grant.launched(session_id) => Some(*id),
            _ => None,
        });
        drop(index);
        launcher
    }

    /// Live grants only, in expiry order. Closed history stays in the ledger.
    pub fn live(&self, mut sample: impl FnMut() -> Option<LeaseClock>) -> Result<Vec<Arc<Grant>>, Failure> {
        let mut index = self.inner.lock().map_err(|_| Failure::Unavailable)?;
        index.expire(&mut sample);
        let mut grants: Vec<_> = index
            .entries
            .values()
            .filter_map(|entry| match &entry.state {
                State::Active { grant, .. } => Some(Arc::clone(grant)),
                State::Pending { .. } | State::Closed => None,
            })
            .collect();
        drop(index);
        grants.sort_unstable_by_key(|grant| (grant.expires_wall_ms, grant.id));
        Ok(grants)
    }

    pub fn expire(&self, mut sample: impl FnMut() -> Option<LeaseClock>) -> Result<(), Failure> {
        self.inner.lock().map_err(|_| Failure::Unavailable)?.expire(&mut sample);
        Ok(())
    }
}

impl Index {
    fn expire(&mut self, sample: &mut impl FnMut() -> Option<LeaseClock>) {
        for entry in self.entries.values_mut() {
            let live = match &mut entry.state {
                State::Pending { lease, .. } => sample().is_some_and(|clock| lease.is_live(clock)),
                State::Active { grant, .. } => grant.is_live(&mut *sample),
                State::Closed => continue,
            };
            if !live {
                entry.state = State::Closed;
            }
        }
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        for entry in self.entries.values() {
            if let State::Active { grant, .. } = &entry.state {
                grant.cancel.cancel();
            }
        }
    }
}

impl Admission {
    pub fn commit(self, mut sample: impl FnMut() -> Option<LeaseClock>) -> Result<Arc<Grant>, Failure> {
        let registry = self.registry.upgrade().ok_or(Failure::Unavailable)?;
        let mut index = registry.lock().map_err(|_| Failure::Unavailable)?;
        let entry = index.entries.get_mut(&self.id).ok_or(Failure::Closed)?;
        let State::Pending {
            scope,
            duration,
            mut lease,
        } = std::mem::replace(&mut entry.state, State::Closed)
        else {
            return Err(Failure::Closed);
        };
        if !sample().is_some_and(|clock| lease.is_live(clock)) {
            return Err(Failure::Closed);
        }
        let grant = Arc::new(Grant {
            id: self.id,
            scope,
            expires_wall_ms: lease.expires_wall_ms(),
            deadline: lease.deadline(),
            lease: Mutex::new(lease),
            cancel: CancellationToken::new(),
            launched: Mutex::new(HashMap::new()),
        });
        entry.state = State::Active {
            grant: Arc::clone(&grant),
            duration,
        };
        // Release the lock before this admission's cancellation-safe Drop.
        drop(index);
        Ok(grant)
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            if let Ok(mut index) = registry.lock() {
                if let Some(entry) = index.entries.get_mut(&self.id) {
                    if matches!(entry.state, State::Pending { .. }) {
                        entry.state = State::Closed;
                    }
                }
            }
        }
    }
}

impl Grant {
    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn scope(&self) -> &AgentAccessScope {
        &self.scope
    }
    pub fn expires_wall_ms(&self) -> u64 {
        self.expires_wall_ms
    }
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
    pub async fn revoked(&self) {
        self.cancel.cancelled().await;
    }

    pub fn is_live(&self, mut sample: impl FnMut() -> Option<LeaseClock>) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        let live = self
            .lease
            .lock()
            .ok()
            .is_some_and(|mut lease| sample().is_some_and(|clock| lease.is_live(clock)));
        if !live {
            self.cancel.cancel();
        }
        live && !self.cancel.is_cancelled()
    }

    pub fn authorizes_operation(&self, operation: AgentOperation, sample: impl FnMut() -> Option<LeaseClock>) -> bool {
        self.is_live(sample) && self.scope.permits(operation)
    }

    /// Explicit bindings name one generation. A launched VM is recognized by
    /// the ID the service minted for it. The caller must supply the live
    /// generation from its own registry, never from a request.
    pub fn authorizes_session(
        &self,
        operation: AgentOperation,
        session_id: &str,
        generation: &str,
        sample: impl FnMut() -> Option<LeaseClock>,
    ) -> bool {
        self.authorizes_operation(operation, sample)
            && match operation {
                AgentOperation::Inspect
                | AgentOperation::Propose
                | AgentOperation::CancelOwn
                | AgentOperation::Execute => {
                    self.scope.permits_session(session_id, generation) || self.launched(session_id)
                }
                AgentOperation::ManageOwnedSessions => self.launched(session_id),
                AgentOperation::Discover | AgentOperation::Launch => false,
            }
    }

    /// Lifecycle, file and log access, including while the VM is stopped.
    pub fn manages(&self, session_id: &str, sample: impl FnMut() -> Option<LeaseClock>) -> bool {
        self.authorizes_operation(AgentOperation::ManageOwnedSessions, sample) && self.launched(session_id)
    }

    fn launched(&self, session_id: &str) -> bool {
        self.launched
            .lock()
            .is_ok_and(|launched| launched.contains_key(session_id))
    }

    /// Record ownership before the VM can run. `exists` lets a full grant
    /// forget VMs that ended without a delete; it never drops one in flight.
    pub fn reserve_launch(
        self: &Arc<Self>,
        session_id: String,
        exists: impl Fn(&str) -> bool,
    ) -> Result<LaunchReservation, Failure> {
        let mut launched = self.launched.lock().map_err(|_| Failure::Unavailable)?;
        if launched.len() >= capsem_proto::AGENT_ACCESS_MAX_SESSION_BINDINGS {
            launched.retain(|id, state| *state == Launch::Starting || exists(id));
        }
        if launched.len() >= capsem_proto::AGENT_ACCESS_MAX_SESSION_BINDINGS {
            return Err(Failure::Capacity);
        }
        if launched.contains_key(&session_id) {
            return Err(Failure::Conflict);
        }
        launched.insert(session_id.clone(), Launch::Starting);
        drop(launched);
        Ok(LaunchReservation {
            grant: Arc::clone(self),
            session_id,
            settled: false,
        })
    }
}

impl LaunchReservation {
    /// Keep ownership only if the grant is still live, so a launch that
    /// outlives its authority is torn down by its caller.
    pub fn settle(mut self, sample: impl FnMut() -> Option<LeaseClock>) -> Result<(), Failure> {
        if !self.grant.is_live(sample) {
            return Err(Failure::Closed);
        }
        let mut launched = self.grant.launched.lock().map_err(|_| Failure::Unavailable)?;
        launched.insert(self.session_id.clone(), Launch::Settled);
        drop(launched);
        self.settled = true;
        Ok(())
    }

    pub fn grant(&self) -> &Arc<Grant> {
        &self.grant
    }
}

impl Drop for LaunchReservation {
    fn drop(&mut self) {
        if !self.settled {
            if let Ok(mut launched) = self.grant.launched.lock() {
                launched.remove(&self.session_id);
            }
        }
    }
}

#[cfg(test)]
mod tests;
