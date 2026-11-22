//! A session's active policy: the one policy file capsem-process enforces.
//!
//! It is built from the built-in defaults, the user's settings.toml and the
//! corp config, written into the session, and pushed to running VMs whenever
//! one of its inputs is edited through the service.
use super::*;

use crate::owner_connection::OwnerConnection;
use capsem_core::net::policy_config::ActivePolicyFile;
mod apply;
pub(crate) use apply::apply_to_owner;

/// One active policy as written: where, and the digest of its exact bytes,
/// which capsem-process echoes back when it applies it.
pub(crate) struct PublishedActivePolicy {
    pub(crate) path: PathBuf,
    pub(crate) digest: String,
    pub(crate) bytes: Vec<u8>,
    pub(crate) runtime: Arc<capsem_core::net::policy_config::CompiledActivePolicy>,
}

impl PublishedActivePolicy {
    pub(crate) fn broker_policy(&self) -> Arc<crate::upstream_broker::BrokerPolicy> {
        crate::upstream_broker::BrokerPolicy::new(self.digest.clone(), Arc::clone(&self.runtime))
    }
}

type VmPolicyRefresh = (
    String,
    std::result::Result<(OwnerConnection, PublishedActivePolicy), String>,
);

impl ServiceState {
    /// Write a session's active policy from the current settings and corp files.
    pub(crate) fn materialize_active_policy(&self, session_dir: &StdPath) -> Result<PublishedActivePolicy> {
        let (settings, corp) = capsem_core::net::policy_config::load_policy_files()
            .map_err(anyhow::Error::msg)
            .context("load the policy inputs")?;
        let active_policy = ActivePolicyFile::from_settings_and_corp(&settings, &corp)
            .map_err(anyhow::Error::msg)
            .context("build the active policy")?;
        publish_active_policy(session_dir, &active_policy)
    }

    /// Capture each launch owner with the policy inputs belonging to it.
    /// Keep the captured owner through publication and reload.
    fn refresh_active_policies(&self) -> Vec<VmPolicyRefresh> {
        let mut targets = Vec::new();
        for (id, info) in self.instances.lock().unwrap().iter() {
            targets.push((
                id.clone(),
                OwnerConnection::capture(info),
                info.session_dir.clone(),
                info.environment.clone(),
            ));
        }
        targets
            .into_iter()
            .map(|(id, owner, session_dir, environment)| {
                let published = owner.and_then(|owner| {
                    owner.validate(self, false)?;
                    let policy = self
                        .materialize_environment_policy(
                            &session_dir,
                            environment.as_ref().map(|binding| &binding.boot),
                            environment.as_ref().map(|binding| &binding.live_policy),
                        )
                        .map_err(|error| format!("{error:#}"))?;
                    Ok((owner, policy))
                });
                (id, published)
            })
            .collect()
    }
}

/// Deliver the current policy to every running VM: re-materialize each
/// session's active policy, then send those exact bytes to capsem-process. Mutation
/// routes call this so an edit is enforced before the route returns.
///
/// A VM counts as updated only when it reports applying the exact bytes this
/// call wrote; an acknowledgement of some other active policy -- one written
/// by a concurrent edit -- is a failure. One VM that fails does not stop the
/// others: the edit is applied everywhere it can be, and the error names the
/// VMs left on their previous policy. A VM silently left on stale policy is
/// the worse outcome, so any such VM fails the request.
pub(crate) async fn push_policy_to_running_instances(
    state: &Arc<ServiceState>,
    _mutation: &PolicyMutation<'_>,
) -> Result<usize, AppError> {
    let managed = state
        .off_worker(|_| capsem_core::net::policy_config::load_managed_session_policy())
        .await?;
    match managed {
        Ok(policy) => state.managed.reload_policy(policy, _mutation).await.map_err(|_| {
            AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "managed lease policy reload failed".into(),
            )
        })?,
        Err(_) => {
            state
                .managed
                .deny_policy(_mutation)
                .await
                .map_err(|_| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, "managed lease denial failed".into()))?;
            return Err(AppError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "managed lease policy invalid".into(),
            ));
        }
    }
    let published = state.off_worker(|state| state.refresh_active_policies()).await?;
    let mut total = published.len();

    let mut failures = reload_refreshed_owners(state, _mutation, published).await;
    let (standalone_total, standalone_failures) = crate::standalone_proxy::refresh_policies(state).await?;
    total += standalone_total;
    failures.extend(standalone_failures);

    if failures.is_empty() {
        Ok(total)
    } else {
        let subjects = if standalone_total == 0 {
            "VMs"
        } else {
            "VMs and proxy sessions"
        };
        Err(AppError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "policy applied to {} of {total} running {subjects}; not applied: {}",
                total - failures.len(),
                failures.join(", ")
            ),
        ))
    }
}

async fn reload_refreshed_owners(
    state: &Arc<ServiceState>,
    mutation: &PolicyMutation<'_>,
    published: Vec<VmPolicyRefresh>,
) -> Vec<String> {
    let mut failures = Vec::new();
    let targets = {
        let instances = state.instances.lock().unwrap();
        published
            .into_iter()
            .filter_map(|(id, result)| match result {
                Err(error) => {
                    failures.push(format!("{id}: {error}"));
                    None
                }
                // A VM that stopped since it was listed has nothing to reload.
                Ok(target) if instances.contains_key(&id) => Some(target),
                Ok(_) => None,
            })
            .collect::<Vec<_>>()
    };
    let results = futures::future::join_all(targets.iter().map(|(owner, policy)| async move {
        apply_to_owner(state, owner, policy, mutation)
            .await
            .err()
            .map(|error| format!("{}: {error}", owner.id()))
    }))
    .await;
    failures.extend(results.into_iter().flatten());
    failures
}

/// Serialize once, compile the exact bytes for the host broker, and retain the
/// identical bytes for the confined owner. Both workload input models use this rail.
pub(crate) fn publish_active_policy(
    session_dir: &StdPath,
    active_policy: &ActivePolicyFile,
) -> Result<PublishedActivePolicy> {
    let active_policy_dir = session_dir.join(ACTIVE_POLICY_DIR);
    std::fs::create_dir_all(&active_policy_dir).with_context(|| format!("create {}", active_policy_dir.display()))?;
    let active_policy_path = active_policy_dir.join(ACTIVE_POLICY_FILE);
    let serialized = toml::to_string_pretty(active_policy).context("serialize active policy")?;
    let exact: ActivePolicyFile = toml::from_str(&serialized).context("parse serialized active policy")?;
    let runtime = Arc::new(
        exact
            .compile_runtime()
            .map_err(anyhow::Error::msg)
            .context("compile serialized active policy")?,
    );
    // Keep the durable audit copy whole; the same exact bytes are sent to
    // capsem-process over its authenticated coordinator channel.
    capsem_foundation::unix::fs::atomic_write_private(&active_policy_path, serialized.as_bytes())
        .with_context(|| format!("write {}", active_policy_path.display()))?;
    Ok(PublishedActivePolicy {
        path: active_policy_path,
        digest: capsem_core::net::policy_config::active_policy_digest(serialized.as_bytes()),
        bytes: serialized.into_bytes(),
        runtime,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{
        insert_fake_instance_with_session_dir, install_empty_settings_env, make_asset_state, SETTINGS_ENV_LOCK,
    };

    #[tokio::test]
    async fn a_prepared_reload_cannot_be_delivered_to_a_replacement_generation() {
        let _env = SETTINGS_ENV_LOCK.lock().await;
        let directory = tempfile::tempdir().unwrap();
        let (_settings, _, _) = install_empty_settings_env(&directory);
        let state = make_asset_state(directory.path().join("assets"));
        let session = directory.path().join("session");
        let id = "policy-replacement";
        insert_fake_instance_with_session_dir(&state, id, std::process::id(), session.clone());
        let mutation = state.policy_mutation.begin().await;
        let published = state.off_worker(|state| state.refresh_active_policies()).await.unwrap();
        let original = published[0].1.as_ref().unwrap().0.generation();
        insert_fake_instance_with_session_dir(&state, id, std::process::id(), session);
        let replacement = state.instances.lock().unwrap()[id].generation;
        assert_ne!(original, replacement);

        assert_eq!(
            reload_refreshed_owners(&state, &mutation, published).await,
            ["policy-replacement: VM owner changed during IPC admission"]
        );
    }
}
