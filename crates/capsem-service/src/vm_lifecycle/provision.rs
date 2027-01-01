use super::*;

#[cfg(test)]
mod tests;

impl ServiceState {
    /// Every VM generation that currently occupies a capacity slot: registered
    /// instances plus evicted generations whose native process has not yet
    /// confirmed exit (including interrupted exit waits).
    fn occupied_vm_slots(&self) -> Vec<(String, Option<uuid::Uuid>)> {
        let mut seen = std::collections::HashSet::new();
        let mut occupied = Vec::new();
        for info in self.instances.lock().unwrap().values() {
            let key = (info.id.clone(), info.generation);
            if seen.insert(key.clone()) {
                occupied.push((key.0, Some(key.1)));
            }
        }
        for (id, generation) in self.retirements.live_generations() {
            let key = (id, generation);
            if seen.insert(key.clone()) {
                occupied.push((key.0, Some(key.1)));
            }
        }
        occupied
    }

    /// Claim one of the `max_concurrent_vms` places for a launch.
    #[cfg(test)]
    pub(super) fn reserve_launch_slot(
        &self,
        id: &str,
        new_name: Option<&str>,
    ) -> Result<capsem_service::lifecycle::LaunchSlot<'_>> {
        self.reserve_launch_slot_for_generation(id, new_name, None)
    }

    /// Claim one of the `max_concurrent_vms` places for a specific spawn
    /// generation so eviction from `instances` cannot free the slot before the
    /// native process exits.
    pub(super) fn reserve_launch_slot_for_generation(
        &self,
        id: &str,
        new_name: Option<&str>,
        generation: Option<uuid::Uuid>,
    ) -> Result<capsem_service::lifecycle::LaunchSlot<'_>> {
        use capsem_service::lifecycle::SlotDenied;
        let settings = capsem_core::net::policy_config::load_merged_vm_settings();
        let limit = settings.max_concurrent_vms.unwrap_or(10) as usize;
        let reserve = || {
            self.lifecycle
                .reserve_slot_for_generation(id, generation, new_name, limit, || self.occupied_vm_slots())
        };
        let slot = match reserve() {
            // Records of dead VMs are reclaimed only when they would matter.
            Err(SlotDenied::Full(_)) => {
                self.cleanup_stale_instances();
                self.reconcile_interrupted_retirements();
                reserve()
            }
            slot => slot,
        };
        slot.map_err(|denied| {
            crate::lifecycle_readiness::SelectionRefusal(AppError::new(StatusCode::CONFLICT, denied.to_string())).into()
        })
    }

    pub(crate) fn provision_sandbox(self: &Arc<Self>, options: ProvisionOptions) -> Result<()> {
        self.provision_sandbox_generation(options, capsem_crypto::uuid_v4())
    }

    pub(crate) fn provision_sandbox_generation(
        self: &Arc<Self>,
        options: ProvisionOptions,
        generation: uuid::Uuid,
    ) -> Result<()> {
        anyhow::ensure!(!generation.is_nil(), "VM spawn generation is nil");
        let _launch = self.lifecycle.admit()?;
        let ProvisionOptions {
            environment,
            id,
            name,
            ram_mb,
            cpus,
            scratch_disk_size_gb,
            version_override,
            persistent,
            mut env,
            labels,
            from,
            description,
        } = options;
        let labels = non_empty_labels(labels);
        // The blocking producer owns this boundary, including while an HTTP
        // waiter disappears. The expectation is matching data, never authority.
        let _selection = from.as_ref().map(|_| self.policy_mutation.begin_blocking());
        if let Some(clone) = &from {
            anyhow::ensure!(
                !clone
                    .cancel
                    .as_ref()
                    .is_some_and(|tokens| tokens.iter().any(|token| token.is_cancelled())),
                "managed creation cancelled before source selection"
            );
            if let Some(expected) = &clone.expected {
                self.verify_lifecycle_selection(&clone.source, capsem_api::VmLifecycleIntent::Clone, expected)
                    .map_err(crate::lifecycle_readiness::SelectionRefusal)?;
            }
        }

        self.ensure_disk_for_launch()?;
        if !(1..=8).contains(&cpus) {
            return Err(anyhow!("cpus must be between 1 and 8"));
        }
        if !(256..=16384).contains(&ram_mb) {
            return Err(anyhow!("ram_mb must be between 256 and 16384"));
        }

        if persistent {
            validate_vm_name(name)?;
        }
        // Held to the end: the name and the place are this launch's before
        // the registry is read, so no second launch can pass the same check.
        let _slot = self.reserve_launch_slot_for_generation(id, persistent.then_some(name), Some(generation))?;
        if persistent && self.persistent_registry.lock().unwrap().contains(name) {
            return Err(anyhow!(
                "persistent VM \"{}\" already exists. Use `capsem resume {}` to reconnect.",
                name,
                name
            ));
        }
        let registered = || self.instances.lock().unwrap().contains_key(id);
        if registered() {
            self.cleanup_stale_instances();
            if registered() {
                return Err(anyhow!("sandbox already exists: {}", id));
            }
        }

        // Validate source sandbox if --from provided
        let mut source_socket = None;
        let source_entry = if let Some(ref clone) = from {
            let admitted = self
                .lifecycle_selection(&clone.source, capsem_api::VmLifecycleIntent::Clone)
                .map_err(crate::lifecycle_readiness::SelectionRefusal)?;
            if let Some(locked) = &clone.locked_source_ids {
                if !locked.iter().any(|locked_id| locked_id == &admitted.id) {
                    return Err(anyhow::Error::new(crate::lifecycle_readiness::SelectionRefusal(
                        AppError::new(
                            StatusCode::CONFLICT,
                            "clone source changed while acquiring lifecycle locks; retry".into(),
                        ),
                    )));
                }
            }
            if let Some(expected) = &clone.expected {
                self.verify_lifecycle_selection(&clone.source, capsem_api::VmLifecycleIntent::Clone, expected)
                    .map_err(crate::lifecycle_readiness::SelectionRefusal)?;
            }
            let registry = self.persistent_registry.lock().unwrap();
            let entry = registry
                .list()
                .find(|entry| super::persistent_entry_vm_id(entry) == admitted.id)
                .ok_or_else(|| anyhow!("source sandbox '{}' not found", clone.source))?
                .clone();
            drop(registry);
            source_socket = self
                .instances
                .lock()
                .unwrap()
                .get(&admitted.id)
                .map(|instance| instance.uds_path.clone());
            self.verify_lifecycle_selection(&clone.source, capsem_api::VmLifecycleIntent::Clone, &admitted)
                .map_err(crate::lifecycle_readiness::SelectionRefusal)?;
            // A VM in the old shape is refused, never laundered into a clone.
            self.validate_persistent_entry(&entry)?;
            Some(entry)
        } else {
            None
        };
        let environment = environment.or_else(|| source_entry.as_ref().and_then(|entry| entry.environment.clone()));
        if let Some(reference) = &environment {
            tokio::runtime::Handle::current()
                .block_on(crate::environment_launch::require_active_for_new_vm(
                    self,
                    &reference.environment_id,
                ))
                .map_err(crate::lifecycle_readiness::SelectionRefusal)?;
        }
        anyhow::ensure!(
            environment.is_none() || env.is_none(),
            "saved environment cannot include inline guest variables"
        );

        // If cloning from a source sandbox, inherit its base_version.
        let version = if let Some(ref entry) = source_entry {
            entry.base_version.clone()
        } else {
            version_override.unwrap_or_else(|| self.current_version.clone())
        };

        // A clone brings its source's disk, whatever size new ones get.
        let scratch_disk_size_gb = match &source_entry {
            Some(entry) => session_rootfs_size_gb(entry)?,
            None => scratch_disk_size_gb,
        };

        let from_name = from.as_ref().map(|clone| clone.source.clone());
        info!(id, version, persistent, from = from_name, "provision_sandbox called");

        // A clone boots its source's images; a new VM the runtime asset set.
        // Both are checked before any session state exists.
        let (resolved, asset_pins) = match &source_entry {
            Some(entry) => (
                self.resolve_pinned_asset_paths(&entry.asset_pins)?,
                entry.asset_pins.clone(),
            ),
            None => {
                let set = self.runtime_asset_set()?;
                (set.resolved, set.pins)
            }
        };
        self.validate_pinned_asset_files(&resolved, &asset_pins)?;

        let uds_path = self.instance_socket_path(id)?;
        // Persistent VMs go in persistent/, ephemeral in sessions/
        let session_dir = if persistent {
            self.run_dir.join("persistent").join(id)
        } else {
            self.run_dir.join("sessions").join(id)
        };

        info!(uds_path = %uds_path.display(), "using uds_path");
        info!(session_dir = %session_dir.display(), "using session_dir");

        let _ = std::fs::create_dir_all(uds_path.parent().unwrap());
        let unfinished = persistent
            .then(|| self.begin_saved_sandbox(id))
            .transpose()
            .context("record the new sandbox")?;
        let _ = std::fs::create_dir_all(&session_dir);

        // If cloning from a source sandbox, clone its state into the new session directory
        if let Some(ref entry) = source_entry {
            info!(from = entry.name, session_dir = %session_dir.display(), "cloning session from source sandbox");
            // A running source is cloned by its own process, frozen for the
            // copy; provision runs on the blocking pool, so wait for it here.
            tokio::runtime::Handle::current()
                .block_on(crate::vm_files::clone_session_state(
                    self,
                    &super::persistent_entry_vm_id(entry),
                    source_socket.as_deref(),
                    entry.session_dir.clone(),
                    session_dir.clone(),
                ))
                .map_err(anyhow::Error::msg)
                .context("failed to clone sandbox state")?;
            let replace_carried = from.as_ref().is_some_and(|clone| clone.replace_image)
                || environment.as_ref().is_some_and(|selected| {
                    entry.environment.as_ref() != Some(selected)
                        && !tokio::runtime::Handle::current().block_on(
                            crate::environment_launch::matches_carried_image(self, &session_dir, selected),
                        )
                });
            if replace_carried {
                crate::container_setup::drop_carried_image(&session_dir)
                    .map_err(anyhow::Error::msg)
                    .context("failed to drop the source's staged image")?;
            }
        }

        let crate::environment_launch::EnvironmentLaunch {
            policy: active_policy,
            variables,
            unavailable_credentials,
        } = self.prepare_environment_policy(id, &session_dir, environment.as_ref())?;
        env = variables.or(env);
        let environment_binding = environment.as_ref().map(|reference| {
            let mut binding = crate::environment_launch::EnvironmentBinding::starting(
                reference.clone(),
                active_policy.digest.clone(),
            );
            binding.unavailable_credentials = unavailable_credentials;
            binding
        });
        let active_policy_path = active_policy.path.clone();
        let (upstream_broker, owner_upstream_policy) = crate::upstream_broker::PendingBroker::pair_for_session(
            active_policy.broker_policy(),
            session_dir.clone(),
        )?;
        let upstream_broker = upstream_broker.with_vm_ledger(Arc::clone(&self.ledger_workers), id, &session_dir);
        let upstream_stdio = upstream_broker.worker_stdio()?;
        let (proxy_upstream_broker, proxy_upstream_policy) =
            crate::upstream_broker::PendingBroker::pair(active_policy.broker_policy())?;
        let proxy_upstream_broker =
            proxy_upstream_broker.with_proxy_ledger(Arc::clone(&self.ledger_workers), id, &session_dir);
        let proxy_upstream = proxy_upstream_broker.worker_stream()?;
        let upstream_policy = owner_upstream_policy.merge(proxy_upstream_policy);

        info!(process_binary = %self.process_binary.display(), exists = self.process_binary.exists(), "checking process_binary");

        self.persist_spawn_identity(&session_dir, id, generation)?;
        info!(id, version, asset_version = %resolved.asset_version, "spawning capsem-process");

        let mut child_cmd = tokio::process::Command::new(&self.process_binary);
        if !self.process_binary.exists() {
            info!("process_binary does not exist at absolute path, trying cache/target/cargo/debug/capsem-process");
            child_cmd = tokio::process::Command::new("cache/target/cargo/debug/capsem-process");
        }

        let process_log_path = session_dir.join("process.log");
        let process_log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&process_log_path)
            .context("failed to open process.log")?;

        // Inject VM identity so the guest knows its own name/ID. Anonymous
        // sessions have a generated display name for UI lists, but the guest
        // hostname must remain the opaque route id.
        let guest_name = if persistent { name } else { id };
        guest_env::stage(&session_dir, id, guest_name, env.as_ref())?;
        child_cmd.arg("--vm-name").arg(guest_name);
        crate::service_runtime::telemetry_export::grant_metric_broker(
            &mut child_cmd,
            &capsem_core::net::policy_config::load_settings_and_corp_files().1,
        );

        // Clear inherited env to prevent API key/token leakage, then
        // re-add only the minimal set needed for the process to function.
        // CAPSEM_HOME and CAPSEM_CORP_CONFIG are forwarded so the child loads
        // the same settings/corp contract as the service.
        child_cmd.env_clear();
        for key in PROCESS_ENV_ALLOWLIST {
            if let Ok(val) = std::env::var(key) {
                child_cmd.env(key, val);
            }
        }
        // W4: propagate trace context to the child process.
        // CAPSEM_VM_ID, CAPSEM_TRACE_ID, TRACEPARENT, TRACESTATE.
        for (k, v) in capsem_foundation::telemetry::child_trace_env(id) {
            child_cmd.env(k, v);
        }

        let process_spawn_span = tracing::debug_span!(
            target: "capsem.launch",
            capsem_foundation::telemetry::LAUNCH_PROCESS_SPAWN_SPAN,
            boot_mode = "provision",
            status = tracing::field::Empty,
        );
        let (child, retirement) = match process_spawn_span.in_scope(|| {
            child_cmd
                .env(
                    "RUST_LOG",
                    std::env::var("RUST_LOG")
                        .unwrap_or_else(|_| capsem_foundation::telemetry::with_subsys_targets("capsem=info")),
                )
                .arg("--id")
                .arg(id)
                .arg("--parent-pid")
                .arg(std::process::id().to_string())
                .arg("--spawn-generation")
                .arg(generation.to_string())
                .arg("--assets-dir")
                .arg(&self.assets_dir)
                .arg("--rootfs")
                .arg(&resolved.rootfs)
                .arg("--kernel")
                .arg(&resolved.kernel)
                .arg("--initrd")
                .arg(&resolved.initrd)
                // The VM's own pins. Boot verifies against these, never
                // against whatever the installed manifest names today.
                .arg("--expected-kernel-hash")
                .arg(&asset_pins.kernel.hash)
                .arg("--expected-initrd-hash")
                .arg(&asset_pins.initrd.hash)
                .arg("--expected-rootfs-hash")
                .arg(&asset_pins.rootfs.hash)
                .arg("--session-dir")
                .arg(&session_dir)
                .arg("--active-policy")
                .arg(&active_policy_path)
                .arg("--cpus")
                .arg(cpus.to_string())
                .arg("--ram-mb")
                .arg(ram_mb.to_string())
                .arg("--scratch-disk-size-gb")
                .arg(scratch_disk_size_gb.to_string())
                .arg("--uds-path")
                .arg(&uds_path)
                // Explicitly, because `uds_path` may have been shortened out
                // of the run tree and cannot be walked back up.
                .arg("--run-dir")
                .arg(&self.run_dir)
                .arg("--service-socket")
                .arg(&self.service_socket)
                .stdin(upstream_stdio)
                .stdout(std::process::Stdio::from(process_log_file.try_clone()?))
                .stderr(std::process::Stdio::from(process_log_file));
            self.retirements.spawn(id, generation, &mut child_cmd)
        }) {
            Ok(child) => {
                process_spawn_span.record("status", "ok");
                child
            }
            Err(error) => {
                process_spawn_span.record("status", "error");
                return Err(error.context("failed to spawn capsem-process"));
            }
        };

        let pid = child.id().unwrap_or(0);
        info!(id, pid, version, asset_version = %resolved.asset_version, "capsem-process spawned");

        let proxy = match crate::proxy_worker::spawn_for_session(
            &self.proxy_binary,
            active_policy.bytes,
            &session_dir.join("proxy.log"),
        ) {
            Ok(proxy) => proxy,
            Err(error) => {
                let _reaper = instance_reaper::kill_and_reap(child, retirement);
                return Err(error.context("start confined proxy worker"));
            }
        };
        if let Err(error) =
            tokio::runtime::Handle::current().block_on(self.grant_proxy_ledger(id, &session_dir, &proxy))
        {
            let _reaper = instance_reaper::kill_and_reap(child, retirement);
            return Err(error);
        }
        if let Err(error) =
            tokio::runtime::Handle::current().block_on(self.grant_proxy_credentials(&proxy, Some((id, generation))))
        {
            let _reaper = instance_reaper::kill_and_reap(child, retirement);
            return Err(error);
        }
        if let Err(error) = tokio::runtime::Handle::current().block_on(self.grant_proxy_private_names(id, &proxy)) {
            let _reaper = instance_reaper::kill_and_reap(child, retirement);
            return Err(error);
        }
        if let Err(error) = tokio::runtime::Handle::current().block_on(proxy.grant(
            capsem_proto::proxy_control::ProxyCapability::Upstream,
            proxy_upstream.into(),
        )) {
            let _reaper = instance_reaper::kill_and_reap(child, retirement);
            return Err(error.context("grant proxy upstream broker"));
        }
        let upstream_broker = upstream_broker.with_proxy(proxy.clone());

        // Provisioning runs on a blocking thread that keeps the runtime
        // handle, so the event lands before anything can stop the session.
        let created = capsem_proto::host_session::HostSessionDetail {
            persistent,
            ram_bytes: ram_mb.saturating_mul(1024 * 1024),
            scratch_disk_size_gb,
            storage_mode: "virtiofs".to_string(),
            rootfs_hash: Some(asset_pins.rootfs.hash.clone()),
            rootfs_version: Some(version.clone()),
            forked_from: from_name.clone(),
            ..Default::default()
        };
        if let Err(error) = tokio::runtime::Handle::current().block_on(self.record_host_session_created(id, created)) {
            let _reaper = instance_reaper::kill_and_reap(child, retirement);
            return Err(error.context("failed to record the session in the host ledger"));
        }

        if persistent {
            let registration = self.persistent_registry.lock().unwrap().register(PersistentVmEntry {
                environment,
                id: id.to_string(),
                name: name.to_string(),
                legacy_profile_id: None,
                asset_pins: asset_pins.clone(),
                ram_mb,
                cpus,
                base_version: version.clone(),
                created_at: format!(
                    "{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs()
                ),
                session_dir: session_dir.clone(),
                forked_from: from_name.clone(),
                description,
                suspended: false,
                defunct: false,
                last_error: None,
                checkpoint_path: None,
                env: env.clone(),
                labels: labels.clone(),
            });
            if let Err(error) = registration {
                let _reaper = instance_reaper::kill_and_reap(child, retirement);
                return Err(error);
            }
            if let Some(unfinished) = unfinished {
                unfinished.finish();
            }
        }

        let authority = crate::instance::WorkerAuthority::default();
        let upstream_grant = authority.grant();
        let proxy_upstream_grant = authority.grant();
        let mut instances = self.instances.lock().unwrap();
        instances.insert(
            id.to_string(),
            InstanceInfo {
                environment: environment_binding,
                terminal: None,
                browser_request: None,
                browser_revision: 0,
                credential_login: None,
                pending_credentials: Vec::new(),
                generation,
                authority,
                upstream_policy,
                id: id.to_string(),
                name: name.to_string(),
                asset_pins,
                pid,
                uds_path: uds_path.clone(),
                session_dir: session_dir.clone(),
                ram_mb,
                cpus,
                start_time: std::time::Instant::now(),
                base_version: version,
                persistent,
                env,
                labels,
                forked_from: from_name,
            },
        );
        drop(instances);
        if let Err(error) = self.register_proxy_worker(id, generation, proxy.clone()) {
            self.evict_instance(id, generation);
            let _reaper = instance_reaper::kill_and_reap(child, retirement);
            return Err(error.context("register proxy worker"));
        }
        if let Err(error) = tokio::runtime::Handle::current().block_on(
            crate::service_runtime::telemetry_export::grant_proxy_metric_broker(self, id, generation, &proxy),
        ) {
            self.evict_instance(id, generation);
            let _reaper = instance_reaper::kill_and_reap(child, retirement);
            return Err(error);
        }
        let retirement = retirement.with_brokers([
            upstream_broker
                .with_approvals(self, id, generation, &session_dir)
                .start(upstream_grant),
            proxy_upstream_broker
                .with_approvals(self, id, generation, &session_dir)
                .start(proxy_upstream_grant),
        ]);
        crate::terminal_observer::start(Arc::clone(self), id.to_string(), generation);
        let _reaper = instance_reaper::spawn_exit_reaper(
            child,
            id.to_string(),
            name.to_string(),
            Arc::clone(self),
            uds_path,
            session_dir,
            retirement,
        );
        guest_lifecycle::spawn_suspend_listener(Arc::clone(self), id.to_string(), generation);

        Ok(())
    }
}
