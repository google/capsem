use super::{InstanceInfo, ServiceState};

/// Atomically claim teardown ownership for an instance. The child watcher
/// uses the same map removal as its ownership token, so only one side wins.
///
/// Returns the claimed record. Whether the sandbox is kept is decided here and
/// not by an earlier look at it: a user can save it while its stop is queued.
pub(super) fn claim_shutdown_instance(
    state: &ServiceState,
    id: &str,
    generation: uuid::Uuid,
    mode: ShutdownMode,
) -> Option<InstanceInfo> {
    let info = state.evict_instance_if(id, generation, |info| {
        !(info.persistent && mode == ShutdownMode::DiscardTemporary)
    })?;
    state.connections.fence_runtime(
        id,
        generation,
        super::connection_routes::lifecycle::stop_policy(info.persistent, true),
    );
    Some(info)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ShutdownMode {
    Retain,
    Discard,
    /// `Discard` for a plain purge, which leaves saved sandboxes running.
    DiscardTemporary,
    /// A temporary sandbox at a service-wide stop: its files are deleted next,
    /// so it only gets a moment to end cleanly.
    ServiceStopTemporary,
    /// Preserve failed-launch evidence without waiting for a guest to boot.
    FailedCreate,
}

impl ShutdownMode {
    /// Stopping the service, for an update for example, is no reason to lose
    /// files: a kept sandbox gets the same time as when it is stopped alone.
    pub(super) fn for_service_stop(persistent: bool) -> Self {
        if persistent {
            Self::Retain
        } else {
            Self::ServiceStopTemporary
        }
    }

    /// The mode for the record actually claimed: a sandbox saved after a
    /// service stop listed it as temporary still gets its time to save.
    pub(super) fn for_claimed(self, persistent: bool) -> Self {
        match self {
            Self::ServiceStopTemporary if persistent => Self::Retain,
            mode => mode,
        }
    }

    pub(super) fn retains_state(self) -> bool {
        matches!(self, Self::Retain | Self::ServiceStopTemporary | Self::FailedCreate)
    }

    /// How long the guest is given to exit on its own before SIGKILL.
    ///
    /// `Retain` is the graceful path: the guest syncs its filesystem and
    /// writes bash history before teardown, and whatever has not reached the
    /// disk when the budget expires is lost. Five seconds was sized for an
    /// idle developer machine. On a loaded runner with several VMs competing
    /// for I/O the sync did not finish, the guest was killed, and a persistent
    /// VM resumed without files it had acknowledged writing.
    ///
    /// `Discard` keeps its short budget: the session directory is about to be
    /// removed, so there is nothing for a sync to preserve.
    pub(super) fn exit_timeout(self) -> std::time::Duration {
        match self {
            Self::Retain => std::time::Duration::from_secs(60),
            Self::Discard | Self::DiscardTemporary => std::time::Duration::from_secs(1),
            Self::ServiceStopTemporary | Self::FailedCreate => std::time::Duration::from_secs(2),
        }
    }
}

#[cfg(test)]
mod tests;
