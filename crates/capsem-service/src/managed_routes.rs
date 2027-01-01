//! Public managed ownership routes use the existing durable lifecycle owner.
use super::*;
use capsem_core::managed_sessions::{
    controller::{Controller, EffectBounds, Failure},
    Capability, LeasePolicy, Registry, Snapshot, State as OwnershipState,
};
use capsem_core::net::policy_config::ManagedSessionPolicy;
use std::time::{Duration, UNIX_EPOCH};

pub(crate) struct Runtime {
    controller: Controller,
    grants: Arc<capsem_credentials::GrantAuthority>,
    policy: std::sync::RwLock<Option<ManagedSessionPolicy>>,
}

impl Runtime {
    pub(crate) fn grant_authority(&self) -> Arc<capsem_credentials::GrantAuthority> {
        Arc::clone(&self.grants)
    }
    pub(crate) async fn credential_owner(
        &self,
        binding: &capsem_core::managed_sessions::VmBinding,
    ) -> Result<Option<capsem_core::managed_sessions::controller::CredentialOwner>, Failure> {
        self.policy()?;
        self.controller.credential_owner(binding).await
    }
    fn policy(&self) -> Result<ManagedSessionPolicy, Failure> {
        self.policy
            .read()
            .map_err(|_| Failure::StoreUnavailable)?
            .ok_or(Failure::StoreUnavailable)
    }

    pub(crate) async fn reload_policy(
        &self,
        policy: ManagedSessionPolicy,
        _mutation: &PolicyMutation<'_>,
    ) -> Result<(), Failure> {
        policy.validate().map_err(|_| Failure::StoreUnavailable)?;
        *self.policy.write().map_err(|_| Failure::StoreUnavailable)? = Some(policy);
        let limit = LeasePolicy::new(Duration::from_secs(u64::from(policy.lease_seconds)))
            .map_err(|_| Failure::StoreUnavailable)?;
        self.controller.set_lease_limit(limit).await.map(|_| ())
    }

    pub(crate) async fn deny_policy(&self, _mutation: &PolicyMutation<'_>) -> Result<(), Failure> {
        *self.policy.write().map_err(|_| Failure::StoreUnavailable)? = None;
        self.controller.deny_lease_admission().await
    }

    pub(crate) async fn owns_vm(&self, binding: &capsem_core::managed_sessions::VmBinding) -> Result<bool, Failure> {
        self.controller.owns_vm(binding).await
    }

    pub(crate) fn open(run_dir: &StdPath, policy: ManagedSessionPolicy) -> Result<Self> {
        policy.validate().map_err(anyhow::Error::msg)?;
        let lifetime = Duration::from_secs(u64::from(policy.lease_seconds));
        Ok(Self {
            controller: Controller::new(
                Registry::open(&run_dir.join("managed-ownership"))?,
                EffectBounds::new(lifetime, lifetime)?,
            ),
            // This authority does not issue connections or grants implicitly.
            // All retirement uses the same generation-specific broker owner.
            grants: Arc::new(capsem_credentials::GrantAuthority::new(
                capsem_credentials::GrantLimits {
                    max_grants: 1024,
                    max_lifetime: lifetime,
                },
            )?),
            policy: std::sync::RwLock::new(Some(policy)),
        })
    }

    pub(crate) fn start_maintenance(state: Arc<ServiceState>) {
        tokio::spawn(Self::recover_pending(Arc::clone(&state)));
        tokio::spawn(async move {
            let runtime = &state.managed;
            loop {
                let policy = match runtime.policy() {
                    Ok(policy) => policy,
                    Err(error) => {
                        warn!(%error, "managed retention policy unavailable");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                if let Err(error) = runtime
                    .controller
                    .prune_closed(Duration::from_secs(u64::from(policy.tombstone_seconds)))
                    .await
                {
                    warn!(%error, "managed tombstone retention remains pending");
                }
                if let Err(error) = runtime
                    .controller
                    .prune_native_retirements(state.native_retirements_path())
                    .await
                {
                    warn!(%error, "managed native receipt retention remains pending");
                }
                tokio::time::sleep(Duration::from_secs(u64::from(policy.renew_after_seconds))).await;
            }
        });
    }

    /// The VMs whose managed recovery is still to come. It finds each by its
    /// directory, so nothing else may move one. `None` when that is unknown.
    pub(crate) async fn recovering_vm_ids(&self) -> Option<std::collections::HashSet<String>> {
        let inventory = match self.controller.recovery_inventory().await {
            Ok(inventory) => inventory,
            Err(error) => {
                warn!(%error, "managed startup inventory unavailable");
                return None;
            }
        };
        let open = inventory
            .iter()
            .filter(|snapshot| snapshot.state() != OwnershipState::Closed);
        Some(
            open.flat_map(|snapshot| [snapshot.vm(), snapshot.spawn_intent()])
                .flatten()
                .map(|binding| binding.id().to_owned())
                .collect(),
        )
    }

    async fn recover_pending(state: Arc<ServiceState>) {
        let runtime = &state.managed;
        let inventory = match runtime.controller.recovery_inventory().await {
            Ok(inventory) => inventory,
            Err(error) => {
                warn!(%error, "managed startup inventory unavailable");
                return;
            }
        };
        let mut workers = tokio::task::JoinSet::new();
        for snapshot in inventory {
            if snapshot.state() == OwnershipState::Closed {
                continue;
            }
            match managed_sessions::recovery::effects(Arc::clone(&state), &snapshot, Arc::clone(&runtime.grants)) {
                Ok(effects) => {
                    let controller = runtime.controller.clone();
                    workers.spawn(async move {
                        if let Err(error) = controller.recover(snapshot.request(), effects).await {
                            warn!(%error, "managed startup cleanup remains pending");
                        }
                    });
                }
                Err(_) => warn!(request = %snapshot.request(), "managed startup target cannot be adopted"),
            }
        }
        while let Some(result) = workers.join_next().await {
            if let Err(error) = result {
                warn!(%error, "managed startup cleanup worker interrupted");
            }
        }
    }
}

pub(crate) struct ManagedError(StatusCode, api::ManagedSessionFailure);

impl ManagedError {
    pub(crate) fn invalid() -> Self {
        Self(
            StatusCode::BAD_REQUEST,
            api::ManagedSessionFailure {
                code: api::ManagedSessionErrorCode::InvalidRequest,
                error: "invalid managed session request".into(),
            },
        )
    }
}

impl From<Failure> for ManagedError {
    fn from(error: Failure) -> Self {
        use api::ManagedSessionErrorCode as Code;
        let (status, code) = match error {
            Failure::Forbidden => (StatusCode::FORBIDDEN, Code::Forbidden),
            Failure::NotFound => (StatusCode::NOT_FOUND, Code::NotFound),
            Failure::DuplicateRequest => (StatusCode::CONFLICT, Code::DuplicateRequest),
            Failure::CreationFailed => (StatusCode::INTERNAL_SERVER_ERROR, Code::CreationFailed),
            Failure::CleanupFailed => (StatusCode::INTERNAL_SERVER_ERROR, Code::CleanupFailed),
            Failure::RecoveryPending => (StatusCode::INTERNAL_SERVER_ERROR, Code::RecoveryPending),
            Failure::StoreUnavailable => (StatusCode::INTERNAL_SERVER_ERROR, Code::StoreUnavailable),
        };
        Self(
            status,
            api::ManagedSessionFailure {
                code,
                error: error.to_string(),
            },
        )
    }
}

impl IntoResponse for ManagedError {
    fn into_response(self) -> axum::response::Response {
        // Only the typed, sanitized diagnostic is available here.
        warn!(status = self.0.as_u16(), code = ?self.1.code, "managed request failed");
        (self.0, Json(self.1)).into_response()
    }
}

fn request_id(value: &str) -> Result<uuid::Uuid, ManagedError> {
    let id = uuid::Uuid::parse_str(value).map_err(|_| ManagedError::invalid())?;
    if id.get_version_num() != 4 || id.get_variant() != uuid::Variant::RFC4122 || id.to_string() != value {
        return Err(ManagedError::invalid());
    }
    Ok(id)
}

fn ownership(snapshot: &Snapshot, policy: ManagedSessionPolicy) -> Result<api::ManagedSessionOwnership, ManagedError> {
    let lease_seconds = match snapshot.lease_duration() {
        Some(duration) => u32::try_from(duration.as_secs()).map_err(|_| Failure::StoreUnavailable)?,
        None => policy.lease_seconds,
    };
    if lease_seconds < 2 {
        return Err(Failure::StoreUnavailable.into());
    }
    let expiry = UNIX_EPOCH
        .checked_add(Duration::from_millis(snapshot.expires_wall_ms().unwrap_or(0)))
        .ok_or(Failure::StoreUnavailable)?;
    Ok(api::ManagedSessionOwnership {
        request_id: snapshot.request().to_string(),
        generation: snapshot.generation().to_string(),
        expires_at: capsem_foundation::time::format_rfc3339_millis(expiry),
        lease_seconds,
        renew_after_seconds: policy.renew_after_seconds.min(lease_seconds - 1),
    })
}

fn session(
    state: &ServiceState,
    snapshot: &Snapshot,
    policy: ManagedSessionPolicy,
) -> Result<Option<ProvisionResponse>, ManagedError> {
    let Some(binding) = snapshot.vm() else { return Ok(None) };
    let instances = state.instances.lock().unwrap();
    let Some(instance) = instances.get(binding.id()) else {
        return Ok(None);
    };
    if instance.generation != binding.generation() || instance.persistent {
        return Err(Failure::RecoveryPending.into());
    }
    let mut response = ProvisionResponse::new(
        instance.id.clone(),
        instance.name.clone(),
        VmLifecycleState::Running,
        false,
        false,
        VmLifecycleState::Running.available_actions(false, false),
    );
    drop(instances);
    response.ownership = Some(ownership(snapshot, policy)?);
    Ok(Some(response))
}

pub(crate) async fn create(
    state: Arc<ServiceState>,
    mut payload: ProvisionRequest,
) -> Result<Json<ProvisionResponse>, ManagedError> {
    if payload.name.is_some() || payload.persistent {
        return Err(ManagedError::invalid());
    }
    let managed = payload.managed.take().ok_or_else(ManagedError::invalid)?;
    let request = request_id(&managed.request_id)?;
    let token = Capability::from_bytes(managed.ownership_token.to_bytes());
    let effects = managed_sessions::ManagedLifecycle::new_with_broker(
        Arc::clone(&state),
        payload,
        Arc::clone(&state.managed.grants),
    )
    .map_err(|_| ManagedError::invalid())?;
    let policy = LeasePolicy::new(Duration::from_secs(u64::from(state.managed.policy()?.lease_seconds)))
        .map_err(|_| ManagedError::invalid())?;
    let snapshot = state
        .managed
        .controller
        .create(request, token, policy, Arc::new(effects))
        .await?;
    if snapshot.state() != OwnershipState::Active {
        return Err(Failure::CreationFailed.into());
    }
    Ok(Json(
        session(&state, &snapshot, state.managed.policy()?)?.ok_or(Failure::RecoveryPending)?,
    ))
}

pub(crate) async fn claim(
    _actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    payload: Result<Json<api::ManagedSessionClaimRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<api::ManagedSessionClaimResponse>, ManagedError> {
    let request = request_id(&id)?;
    let Json(payload) = payload.map_err(|_| ManagedError::invalid())?;
    state.managed.policy()?;
    let snapshot = state
        .managed
        .controller
        .claim(request, Capability::from_bytes(payload.ownership_token.to_bytes()))
        .await?;
    let status = match snapshot.state() {
        OwnershipState::Reserved | OwnershipState::Creating => api::ManagedSessionState::Pending,
        OwnershipState::Active => api::ManagedSessionState::Active,
        OwnershipState::Closing => api::ManagedSessionState::Closing,
        OwnershipState::Closed => api::ManagedSessionState::Closed,
        OwnershipState::Unknown => api::ManagedSessionState::Failed,
    };
    let error = if snapshot.state() == OwnershipState::Unknown {
        Some(ManagedError::from(Failure::CreationFailed).1)
    } else {
        None
    };
    let policy = state.managed.policy()?;
    Ok(Json(api::ManagedSessionClaimResponse {
        ownership: ownership(&snapshot, policy)?,
        state: status,
        session: session(&state, &snapshot, policy)?,
        error,
    }))
}

pub(crate) async fn close(
    _actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    payload: Result<Json<api::ManagedSessionCloseRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<api::ManagedSessionCloseResponse>, ManagedError> {
    let request = request_id(&id)?;
    let Json(payload) = payload.map_err(|_| ManagedError::invalid())?;
    let snapshot = state
        .managed
        .controller
        .close(request, Capability::from_bytes(payload.ownership_token.to_bytes()))
        .await?;
    if snapshot.state() != OwnershipState::Closed {
        return Err(Failure::CleanupFailed.into());
    }
    // The outcome reports why the caller closed. It grants no preservation or
    // persistence authority. Crash evidence is owned by the existing reaper.
    let binding = snapshot.spawn_intent().cloned();
    let evidence = binding.clone();
    let evidence_retained = state
        .off_worker(move |state| -> Result<bool> {
            use capsem_foundation::unix::contained::{ContainedDir, EntryKind};
            let Some(binding) = evidence else { return Ok(false) };
            let root = match ContainedDir::open_root(&state.run_dir.join("sessions")) {
                Ok(root) => root,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error.into()),
            };
            let prefix = format!("{}-failed-", binding.id());
            for entry in root.entries()? {
                if entry.kind != EntryKind::Directory || !entry.name.to_string_lossy().starts_with(&prefix) {
                    continue;
                }
                let directory = root.descend(&entry.name)?;
                if capsem_core::session::read_spawn_identity(&directory)?.as_ref() == Some(&binding) {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .await
        .map_err(|_| Failure::CleanupFailed)?
        .map_err(|_| Failure::CleanupFailed)?;
    Ok(Json(api::ManagedSessionCloseResponse {
        request_id: snapshot.request().to_string(),
        generation: snapshot.generation().to_string(),
        state: api::ManagedSessionClosedState::Closed,
        session_id: binding.map(|binding| binding.id().to_owned()),
        evidence_retained,
    }))
}

#[cfg(test)]
mod tests;
