//! Waiting for a created or resumed workload to become ready.

use super::*;

/// How long a workload gets to become ready once its image is on the host.
pub(super) const CREATE_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(110);

/// Wait for the workload `POST /vms/create` started to settle. A detached
/// launcher runs in the background, so readiness is read the way the status
/// route reads it -- through the guest's ready marker -- not only from the
/// live record, which stays `starting` for a detached workload. The shared
/// poll primitive provides the deadline and backoff; callers never retry the
/// mutation that created the VM.
pub(super) async fn wait_for_create(state: &Arc<ServiceState>, id: &str) -> Result<ContainerStatusResponse, AppError> {
    let preparation = crate::environment_launch::preparation_timeout(state, id)
        .await
        .map_err(|error| AppError::new(StatusCode::SERVICE_UNAVAILABLE, error))?;
    wait_for_create_budget(state, id, preparation).await
}

async fn wait_for_create_budget(
    state: &Arc<ServiceState>,
    id: &str,
    preparation: std::time::Duration,
) -> Result<ContainerStatusResponse, AppError> {
    // The download has its own limit. Counting it here left a large image no
    // time to start, or failed the create while it was still arriving.
    let download = capsem_foundation::poll::PollOpts {
        label: "container-image-download",
        ..vm_ready_poll_opts(capsem_api::IMAGE_DOWNLOAD_TIMEOUT_SECS)
    };
    capsem_foundation::poll::poll_until(download, || async {
        let pulling = state
            .containers
            .status(id)
            .is_some_and(|status| status.state == ContainerState::Pulling);
        (!pulling).then_some(())
    })
    .await
    .map_err(|timed_out| AppError::create_timeout(id, timed_out.attempts))?;
    wait_observed(
        state,
        id,
        capsem_foundation::poll::PollOpts {
            label: "container-create-ready",
            ..vm_ready_poll_opts(CREATE_READY_TIMEOUT.saturating_add(preparation).as_secs())
        },
    )
    .await
    .map_err(|timed_out| AppError::create_timeout(id, timed_out.attempts))
}

/// Create, resume and carried-image clones share the same workload barrier.
/// A timeout leaves setup with its service owner; terminal failures are errors.
pub(crate) async fn require_ready(state: &Arc<ServiceState>, id: &str) -> Result<(), AppError> {
    let status = wait_for_create(state, id).await?;
    ready_outcome(id, status)
}

/// The producer captured this owner and its verified budget before releasing
/// native exclusion. Never reselect a replacement owner or its startup timing.
pub(crate) async fn require_owner_ready(
    state: &Arc<ServiceState>,
    owner: &owner_connection::OwnerConnection,
    preparation: std::time::Duration,
) -> Result<(), AppError> {
    let ended = || AppError::new(StatusCode::CONFLICT, "original workload readiness owner ended".into());
    owner.validate(state, false).map_err(|_| ended())?;
    let status = tokio::select! {
        result = wait_for_create_budget(state, owner.id(), preparation) => result?,
        () = owner.revoked() => return Err(ended()),
    };
    owner.validate(state, false).map_err(|_| ended())?;
    ready_outcome(owner.id(), status)
}

fn ready_outcome(id: &str, status: ContainerStatusResponse) -> Result<(), AppError> {
    match status.state {
        ContainerState::Running | ContainerState::Staged => Ok(()),
        ContainerState::Exited | ContainerState::Failed => Err(AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "container workload for VM {id} reached {:?}: {}",
                status.state,
                status.error.unwrap_or_else(|| status
                    .exit_code
                    .map(|code| format!("exit code {code}"))
                    .unwrap_or_else(|| "no failure detail".into()))
            ),
        )),
        ContainerState::Pulling | ContainerState::Staging | ContainerState::Starting | ContainerState::Preparing => {
            unreachable!("container readiness returned a pending state")
        }
    }
}

pub(super) async fn wait_observed(
    state: &Arc<ServiceState>,
    id: &str,
    options: capsem_foundation::poll::PollOpts,
) -> Result<ContainerStatusResponse, capsem_proto::poll::TimedOut> {
    capsem_foundation::poll::poll_until(options, || async {
        let live = state.containers.status(id);
        let id = id.to_owned();
        let observed = state.off_worker(move |state| observe(&state, &id, live)).await;
        let Ok(Ok(Some(status))) = observed else {
            return None;
        };
        (!matches!(
            status.state,
            ContainerState::Pulling | ContainerState::Staging | ContainerState::Starting | ContainerState::Preparing
        ))
        .then_some(status)
    })
    .await
}
