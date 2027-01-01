use super::*;

mod orphans;
mod shutdown;
pub(crate) mod telemetry_export;
#[cfg(test)]
mod tests;

pub(super) async fn run_service() -> Result<()> {
    let args = Args::parse();
    let run_dir = private_run_dir(&capsem_foundation::paths::capsem_run_dir())?;

    let _telemetry_guard = capsem_foundation::telemetry::init(capsem_foundation::telemetry::TelemetryConfig {
        service: "capsem-service",
        sink: capsem_foundation::telemetry::LogSink::File {
            path: run_dir.join("service.log"),
        },
        default_filter: "info",
    })?;
    capsem_foundation::telemetry::install_panic_logger("capsem-service");
    // A detached service's stderr reaches nobody, and the gate and installer
    // send whoever diagnoses a failed start to this log: write the cause here.
    let owns_start = std::sync::atomic::AtomicBool::new(false);
    start_and_serve(args, run_dir.clone(), &owns_start, |_| {})
        .await
        .inspect_err(|error| {
            let reason = format!("{error:#}");
            error!(error = reason, "capsem-service failed");
            // A start that lost to a running service says nothing about it.
            if owns_start.load(std::sync::atomic::Ordering::Relaxed) {
                capsem_foundation::startup_failure::record(&run_dir, &reason);
            }
        })
}

fn private_run_dir(path: &std::path::Path) -> Result<PathBuf> {
    capsem_foundation::unix::fs::ensure_private_dir_restrict_existing(path)
        .with_context(|| format!("restrict service runtime directory {}", path.display()))?;
    path.canonicalize()
        .with_context(|| format!("resolve service runtime directory {}", path.display()))
}

/// `owns_start` is set once this process, and no peer, is the one starting.
async fn start_and_serve(
    args: Args,
    run_dir: PathBuf,
    owns_start: &std::sync::atomic::AtomicBool,
    on_ready: impl FnOnce(Arc<ServiceState>) + Send,
) -> Result<()> {
    let service_launch_span = tracing::info_span!(
        target: "capsem.launch",
        capsem_foundation::telemetry::LAUNCH_SERVICE_SPAN,
        status = tracing::field::Empty,
    );

    service_launch_span.in_scope(|| info!("capsem-service starting up"));
    info!(args = ?args, run_dir = %run_dir.display(), "environment initialized");

    // Optional parent-watch. Symmetric with the companion (tray/gateway)
    // reaper: if the test harness that spawned us dies abruptly, bail
    // rather than linger. Only armed when --parent-pid is passed.
    if let Some(ppid) = args.parent_pid {
        match capsem_guard::watch_parent_or_exit(Some(ppid)) {
            Ok(()) => {}
            Err(e) => {
                info!(parent_pid = ppid, error = %e, "parent watch not armed; exiting 0");
                return Ok(());
            }
        }
    }

    let instances_dir = run_dir.join("instances");
    let sessions_dir = run_dir.join("sessions");
    let persistent_dir = run_dir.join("persistent");
    let _ = std::fs::create_dir_all(&instances_dir);
    let _ = std::fs::create_dir_all(&sessions_dir);
    let _ = std::fs::create_dir_all(&persistent_dir);

    let service_sock = args.uds_path.unwrap_or_else(|| run_dir.join("service.sock"));

    // Self-idempotent startup. Four parallel `capsem-service --uds-path X`
    // invocations must converge on exactly one running service.
    //
    //   1. Fast probe without locking: if someone matching our version is
    //      already serving, exit 0 (happy path for tests and re-runs).
    //   2. Take an flock next to the socket for the critical section:
    //      probe again (double-check), remove any stale socket, bind.
    //      Drop the lock the moment bind() succeeds so peers waiting for
    //      the lock can fast-probe us on their next iteration.
    //   3. Version mismatch refuses to start (do not auto-kill -- destructive).
    //
    // On crash the flock releases automatically (fd close), so failed
    // startups never wedge subsequent ones.
    let current_version = env!("CARGO_PKG_VERSION");
    let probe_timeout = std::time::Duration::from_millis(500);

    // Fast path: someone else already serves a compatible version.
    if service_sock.exists() {
        if let Ok(Some(running)) = startup::probe_running_version(&service_sock, probe_timeout).await {
            if running == current_version {
                info!(
                    socket = %service_sock.display(),
                    version = %running,
                    "compatible capsem-service already running; exiting 0"
                );
                return Ok(());
            }
            eprintln!(
                "capsem-service {} is already running at {}, but this binary is {}.\n\
                 Stop the running service before starting a new one.",
                running,
                service_sock.display(),
                current_version
            );
            return Err(anyhow::anyhow!(
                "version mismatch with running service (running: {}, this: {})",
                running,
                current_version
            ));
        }
    }

    let lock_path = service_sock.with_extension("lock");
    let startup_lock = match startup::StartupLock::acquire(&lock_path, std::time::Duration::from_secs(30))? {
        Some(lock) => lock,
        None => {
            return Err(anyhow::anyhow!(
                "another capsem-service startup holds {} after 30s; aborting",
                lock_path.display()
            ));
        }
    };

    // Under lock: double-check a peer didn't finish starting while we waited.
    if service_sock.exists() {
        match startup::probe_running_version(&service_sock, probe_timeout).await {
            Ok(Some(running)) if running == current_version => {
                info!(
                    socket = %service_sock.display(),
                    version = %running,
                    "peer starter won the race; exiting 0"
                );
                return Ok(());
            }
            Ok(Some(running)) => {
                return Err(anyhow::anyhow!(
                    "version mismatch with running service (running: {}, this: {})",
                    running,
                    current_version
                ));
            }
            Ok(None) => {
                info!(socket = %service_sock.display(), "removing stale socket");
                let _ = std::fs::remove_file(&service_sock);
            }
            Err(e) => {
                warn!(error = %e, socket = %service_sock.display(),
                    "probe failed under lock; removing socket and continuing");
                let _ = std::fs::remove_file(&service_sock);
            }
        }
    }
    // Keep `startup_lock` alive until after UnixListener::bind below. Released
    // where we explicitly drop it, right after bind succeeds.
    let startup_lock_guard = startup_lock;
    owns_start.store(true, std::sync::atomic::Ordering::Relaxed);
    capsem_foundation::startup_failure::clear(&run_dir);

    let process_binary = args
        .process_binary
        .unwrap_or_else(|| PathBuf::from("cache/target/cargo/debug/capsem-process"));
    let proxy_binary = args.proxy_binary.unwrap_or_else(|| find_sibling_binary("capsem-proxy"));
    let ledger_binary = args
        .ledger_binary
        .unwrap_or_else(|| find_sibling_binary("capsem-ledger"));
    let assets_base_dir = args
        .assets_dir
        .unwrap_or_else(|| run_dir.parent().unwrap().join("assets"));

    // Load v2 manifest if available. In dev mode (no manifest or v1), use None.
    let current_version = env!("CARGO_PKG_VERSION").to_string();
    let manifest_path = if assets_base_dir.join("manifest.json").exists() {
        Some(assets_base_dir.join("manifest.json"))
    } else if assets_base_dir.parent().unwrap().join("manifest.json").exists() {
        Some(assets_base_dir.parent().unwrap().join("manifest.json"))
    } else {
        None
    };

    let manifest = manifest_path.and_then(|path| {
        let content = std::fs::read_to_string(&path).ok()?;
        match capsem_assets::asset_manager::ManifestV2::from_json(&content) {
            Ok(m) => {
                info!(asset_version = %m.assets.current, "loaded manifest");
                Some(Arc::new(m))
            }
            Err(e) => {
                warn!(error = %e, "failed to parse manifest");
                None
            }
        }
    });

    let registry_path = run_dir.join("persistent_registry.json");
    let persistent_registry = PersistentRegistry::load(registry_path)?;
    // Stopped VMs laid out before the overlay left the guest share are moved
    // now, so no route reads an image through a path the guest could redirect.
    // A refused VM stays registered and fails loudly when it is resumed.
    for entry in persistent_registry.data.vms.values() {
        if let Err(error) = capsem_core::session::adopt_system_overlay(&entry.session_dir) {
            error!(vm = %entry.name, error = %error, "system overlay refused");
        }
    }
    let mut networks =
        capsem_core::net::network_registry::NetworkRegistry::load(capsem_foundation::paths::capsem_networks_dir())
            .await
            .map_err(|error| anyhow!("load network registry: {error}"))?;
    network_routes::sweep_retired(&mut networks, vm_lifecycle::unix_time_ms());
    info!(
        persistent_vms = persistent_registry.data.vms.len(),
        "loaded persistent VM registry"
    );

    match capsem_core::credential_broker::hydrate_credential_runtime_cache_from_durable_store() {
        Ok(count) => {
            info!(
                component = "credential_store",
                status = "ready",
                loaded_count = count,
                "credential broker runtime cache hydrated"
            );
        }
        Err(error) => {
            warn!(
                component = "credential_store",
                status = "degraded",
                error = %error,
                "credential broker runtime cache hydration failed"
            );
        }
    }

    match tokio::task::spawn_blocking(credential_routes::startup::import_host_inputs).await {
        Ok(Ok(count)) => info!(count, "host credential startup import complete"),
        Ok(Err(error)) => warn!(error = %error, "host credential startup import failed"),
        Err(_) => warn!("host credential startup import worker unavailable"),
    }

    // Clean up stale assets (legacy v*/ dirs, unreferenced hash-named files).
    // Preserve every filename a saved VM pins so cleanup cannot strand a
    // persistent VM on images the current manifest no longer names.
    if let Some(ref m) = manifest {
        let preserve = persistent_registry_asset_filenames(&persistent_registry);
        match capsem_assets::asset_manager::cleanup_unused_assets_preserving(&assets_base_dir, m, preserve) {
            Ok(removed) if !removed.is_empty() => {
                info!(count = removed.len(), "cleaned up stale assets");
            }
            Err(e) => warn!(error = %e, "asset cleanup failed"),
            _ => {}
        }
    }

    let asset_status_path = asset_status_path_for_run_dir(&run_dir);
    let asset_reconcile = load_asset_reconcile_state(&asset_status_path);
    prewarm_system_overlay_template(&run_dir, vm_resources(None, None).scratch_disk_size_gb);
    prewarm_vm_asset_hash_cache(&assets_base_dir, manifest.as_deref(), &current_version);
    // The home's sessions directory, not the run directory's parent: a run
    // directory placed elsewhere (a short socket path under /tmp) once put
    // every such service on one shared ledger.
    let host_ledger = host_ledger::open_host_ledger(&capsem_foundation::paths::capsem_sessions_dir())?;
    let environment_directory = capsem_foundation::paths::capsem_home().join("environments");
    let environment_files = tokio::task::spawn_blocking(move || {
        capsem_service::environment_files::EnvironmentFiles::open(&environment_directory)
    })
    .await
    .context("open environment files worker")??;
    let environments = Arc::new(capsem_service::environment_revisions::EnvironmentRevisions::new(
        Arc::new(environment_files),
        Arc::clone(&host_ledger),
    ));
    let managed = managed_routes::Runtime::open(
        &run_dir,
        capsem_core::net::policy_config::load_managed_session_policy().map_err(anyhow::Error::msg)?,
    )?;
    let connections = connection_routes::Runtime::new(
        capsem_foundation::paths::capsem_home().join("credentials/broker.json"),
        managed.grant_authority(),
    );
    let state = Arc::new(ServiceState {
        managed,
        connections,
        approvals: Default::default(),
        instances: Mutex::new(HashMap::new()),
        proxy_workers: Mutex::new(HashMap::new()),
        standalone_proxies: tokio::sync::Mutex::new(HashMap::new()),
        ledger_workers: Arc::new(ledger_worker::LedgerWorkers::new(
            ledger_binary,
            Some(crate::session_housekeeping::retention_days),
        )),
        retirements: Default::default(),
        session_db_handles: Mutex::new(HashMap::new()),
        persistent_registry: SharedRegistry::new(persistent_registry),
        networks: tokio::sync::Mutex::new(networks),
        process_binary: process_binary.clone(),
        proxy_binary,
        assets_dir: assets_base_dir,
        run_dir: run_dir.clone(),
        service_socket: service_sock.clone(),
        switches: switches::Switches::confined(),
        job_counter: AtomicU64::new(first_job_id()?),
        manifest: RwLock::new(manifest),
        catalog_status: Default::default(),
        current_version,
        asset_reconcile: Mutex::new(asset_reconcile),
        asset_reconcile_inflight: AtomicBool::new(false),
        asset_status_path,
        plugin_policy_cache: GenerationCache::new("service.plugin_policy"),
        host_ledger,
        environments,
        host_stats: Mutex::new(Default::default()),
        last_defunct_reconcile_ms: AtomicU64::new(0),
        containers: Default::default(),
        storage_diagnostics_cache: BoundedCache::new(
            "service.storage_diagnostics",
            capsem_proto::CACHE_SERVICE_STORAGE_DIAGNOSTICS_ENTRIES,
        ),
        persistent_resume_state_cache: KeyedIdentityCache::new(
            "service.persistent_resume",
            capsem_proto::CACHE_SERVICE_PERSISTENT_RESUME_ENTRIES,
        ),
        asset_manifest_cache: IdentityCache::new("service.asset_manifest"),
        list_response_cache: IdentityCache::new("service.vm_list"),
        lifecycle: capsem_service::lifecycle::VmLifecycle::default(),
        disk_watch: Default::default(),
        shutdown_lock: tokio::sync::Mutex::new(()),
        update_lock: Arc::new(tokio::sync::Mutex::new(())),
        policy_mutation: policy_mutation::PolicyMutationLock::default(),
        caller_authority: Arc::new(caller_auth::Authority::default()),
        update_restart: tokio::sync::Notify::new(),
        #[cfg(test)]
        _test_tempdir: None,
    });

    environment_routes::refresh_catalog_sources(&state).await;
    // Refresh the local view when the host administrator replaces corporate
    // files directly. Overview requests copy the last observation from memory.
    let catalog_state = Arc::downgrade(&state);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            let Some(state) = catalog_state.upgrade() else { break };
            environment_routes::refresh_catalog_sources(&state).await;
        }
    });

    let recovery = state
        .environments
        .reconcile_pending(policy_mutation::unix_timestamp_ms())
        .wait()
        .await?;
    info!(
        committed = recovery.committed,
        recovered_unapplied = recovery.recovered_unapplied,
        receipts_bound = recovery.receipts_bound,
        failed = recovery.failed,
        "environment startup reconciliation finished"
    );
    state.hydrate_session_db_handles().await;
    state.hydrate_host_stats().await?;
    state
        .record_service_event(capsem_logger::HostEventKind::ServiceStarted)
        .await?;
    // Kept for the life of the service: dropping the exporter flushes and stops
    // export, and dropping the instruments stops observing sessions.
    let metric_export = telemetry_export::install().await.map(|exporter| {
        let table = telemetry_export::SessionTable::default();
        let instruments = telemetry_export::register(&exporter.meter(), &table);
        telemetry_export::spawn_refresh(Arc::clone(&state), table);
        (exporter, instruments)
    });
    // The count cap only ran when a new failure landed, so a machine that
    // stopped failing kept its last 32 post-mortems forever; this is where a
    // service that is simply running again gets to notice. It is deliberately
    // not a claim that nothing is writing to sessions/ -- orphans from a
    // previous run are reaped below, and they own live session dirs. What
    // makes this safe is the name: only a `-failed-` directory is considered,
    // and those are renamed once, when their session is already dead.
    match state.cull_failed_sessions() {
        Ok(0) => {}
        Ok(culled) => info!(culled, "culled failed session dirs past the retention period"),
        Err(error) => warn!(error = %error, "failed to cull old failed session dirs at startup"),
    }
    state.release_unproven_defunct();
    state.reconcile_persistent_defunct_from_logs();

    asset_background::start_asset_ensure(&state);

    // Reap capsem-process orphans from any prior service run sharing this
    // run_dir. A previous service that crashed (SIGKILL) or was killed by
    // tests left its per-VM processes alive; they still reference our
    // run_dir via --session-dir and will never die on their own. Do this
    // BEFORE stale-socket removal so the orphans get a chance to clean up
    // their own sockets on SIGTERM.
    reap_orphan_capsem_processes(&run_dir)?;
    state.remove_unfinished_sandboxes();
    state.retire_lost_sandboxes().await;
    // Only now is no owner left that could still finish or consume a save.
    state.reconcile_saved_sessions();
    managed_routes::Runtime::start_maintenance(Arc::clone(&state));
    connection_routes::Runtime::start(Arc::clone(&state)).await;

    // Check for running instances to reattach
    info!("scanning for existing sandboxes in {}", instances_dir.display());
    if let Ok(entries) = std::fs::read_dir(&instances_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(ext) = path.extension() {
                if ext == "sock" {
                    // Stale socket from previous run, remove it
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }

    // Periodic cleanup of stale instances (replaces per-handler calls).
    {
        let state_for_cleanup = Arc::clone(&state);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                interval.tick().await;
                if let Err(error) = state_for_cleanup
                    .off_worker(|state| state.cleanup_stale_instances())
                    .await
                {
                    warn!(error = %error.body.error, "stale instance sweep interrupted");
                }
            }
        });
    }

    disk_guard::start(Arc::clone(&state));

    let app = build_service_router(Arc::clone(&state));

    // A service that was killed leaves its gateway's port and token behind.
    // Whoever reaches this one must not take them for the new gateway's, and
    // neither may the readiness poll in `spawn_companions`.
    remove_gateway_runtime_files(&run_dir);

    info!(socket = %service_sock.display(), "listening on UDS");

    let uds = match service_launch_span.in_scope(|| UnixListener::bind(&service_sock).context("failed to bind UDS")) {
        Ok(uds) => {
            service_launch_span.record("status", "ok");
            uds
        }
        Err(error) => {
            service_launch_span.record("status", "error");
            return Err(error);
        }
    };
    // We hold the socket, so we are the service a reaper should kill. Claim the
    // pidfile before releasing the startup lock: from the moment a peer can
    // fast-probe us and exit 0, `$run_dir/service.pid` must already name us and
    // not the peer, whose guard would otherwise erase our pid on its way out.
    //
    // Without a pidfile, every cleanup targeting `$run_dir/service.pid` no-ops
    // silently -- indistinguishable from success -- and the asset gate left a
    // service (and its tray) behind on every run.
    let _pidfile_guard = ServicePidfile::claim(run_dir.join("service.pid"));

    // Socket is bound; release the startup lock so any peer starter still in
    // its flock wait can fast-probe us and exit 0.
    drop(startup_lock_guard);

    if should_start_automatic_update_loop(args.parent_pid) {
        let state_for_updates = Arc::clone(&state);
        // Announced before the first sleep. A proof that waits for this loop to
        // say something had no way to tell "not started" from "started and
        // quiet", and spent a release cycle on the difference.
        info!(
            initial_delay_secs =
                automatic_update_delay(AUTOMATIC_UPDATE_INITIAL_DELAY_ENV, AUTOMATIC_UPDATE_INITIAL_DELAY_SECS,)
                    .as_secs(),
            poll_secs = automatic_update_delay(AUTOMATIC_UPDATE_POLL_ENV, AUTOMATIC_UPDATE_POLL_SECS,).as_secs(),
            "automatic release polling started"
        );
        tokio::spawn(async move {
            run_automatic_update_loop(state_for_updates).await;
        });
    } else {
        info!(
            parent_pid = args.parent_pid,
            "automatic release polling is disabled for the bounded test service"
        );
    }

    // Spawn companion processes (gateway + tray) in the background so the UDS
    // starts accepting immediately. The previous .await here delayed accept()
    // by up to 5s on every startup while polling gateway.token into existence
    // -- fatal under parallel test load. Companions are stateless and can come
    // up after the service is already serving clients.
    struct CompanionManager {
        children: Vec<tokio::process::Child>,
        spawn_task: Option<tokio::task::JoinHandle<()>>,
    }
    let companions = Arc::new(std::sync::Mutex::new(CompanionManager {
        children: Vec::new(),
        spawn_task: None,
    }));
    let companions_for_spawn = Arc::clone(&companions);
    let service_sock_for_spawn = service_sock.clone();
    let run_dir_for_spawn = run_dir.clone();
    let gateway_binary = args.gateway_binary;
    let gateway_port = args.gateway_port;
    let tray_binary = args.tray_binary;
    let state_for_spawn = Arc::clone(&state);

    let spawn_task = tokio::spawn(async move {
        let spawned = spawn_companions(
            state_for_spawn,
            &service_sock_for_spawn,
            &run_dir_for_spawn,
            gateway_binary,
            gateway_port,
            tray_binary,
        )
        .await;
        companions_for_spawn.lock().unwrap().children.extend(spawned);
    });
    companions.lock().unwrap().spawn_task = Some(spawn_task);

    on_ready(Arc::clone(&state));
    let shutdown_state = state.clone();
    let result = shutdown::serve(uds, app, async move {
        tokio::select! {
            _ = shutdown_signal() => {}
            _ = shutdown_state.update_restart.notified() => {
                info!("managed service restart requested");
            }
        }
        info!("service shutting down, stopping VM processes and draining replies");
        kill_all_vm_processes(&shutdown_state).await;
        shutdown_state.stop_all_standalone_proxies().await;
        shutdown_state.ledger_workers.shutdown_all().await;
    })
    .await;

    // Reap companions before the service exits and its manager starts a new
    // cohort. Finish the bounded startup task too: cancellation would kill a
    // gateway that is already serving but has not entered this collection yet.
    let spawn_task = companions.lock().unwrap().spawn_task.take();
    if let Some(task) = spawn_task {
        let _ = task.await;
    }
    let children = std::mem::take(&mut companions.lock().unwrap().children);
    shutdown::stop_companions(children).await;
    remove_gateway_runtime_files(&run_dir);
    if let Err(error) = state
        .record_service_event(capsem_logger::HostEventKind::ServiceStopped)
        .await
    {
        warn!(error = %error, "failed to record the service stop in the host ledger");
    }
    if let Err(error) = state.host_ledger.flush().await {
        warn!(error = %error, "failed to flush the host ledger at shutdown");
    }
    if let Some((exporter, instruments)) = metric_export {
        exporter.shutdown().await;
        drop(instruments);
    }
    info!("shutdown complete");
    result.context("server error")?;

    Ok(())
}

/// Select exact capsem-process argument vectors with a session directly
/// inside this run root. Diagnostic command strings are not ownership data.
///
/// A SIGKILL to capsem-service (crash, OOM, `svc.proc.kill()` in recovery
/// tests) does not propagate to children, so every per-VM `capsem-process`
/// it spawned becomes an orphan with its `--session-dir` still pointing
/// under the dead service's run_dir. When a replacement service starts on
/// the same run_dir it must reap these orphans or the host accumulates
/// wedged Apple VZ instances and leaked vsock ports.
///
/// Matches exact session directories for VM owners and the exact `--run-dir`
/// for gateways. The old gateway must release its singleton and runtime-file
/// ownership before its replacement starts. Selection has no side effects;
/// native handles and fresh ancestry verification authorize retirement.
pub(super) fn find_orphan_capsem_pids(
    processes: &[capsem_foundation::proctable::Process],
    run_dir: &std::path::Path,
) -> Vec<i32> {
    use std::ffi::OsStr;
    use std::path::Component;
    processes
        .iter()
        .filter_map(|process| {
            let scope_argument = match std::path::Path::new(process.argv.first()?).file_name()? {
                binary if binary == OsStr::new("capsem-process") => "--session-dir",
                binary if binary == OsStr::new("capsem-gateway") => "--run-dir",
                _ => return None,
            };
            let pid = i32::try_from(process.pid).ok().filter(|pid| *pid > 0)?;
            let mut arguments = process.argv.iter().skip(1);
            let mut directory = None;
            while let Some(argument) = arguments.next() {
                if argument == scope_argument {
                    if directory.is_some() {
                        return None;
                    }
                    directory = Some(std::path::Path::new(arguments.next()?));
                }
            }
            let directory = directory?;
            if scope_argument == "--run-dir" {
                return (directory == run_dir).then_some(pid);
            }
            let relative = directory.strip_prefix(run_dir).ok()?;
            let mut components = relative.components();
            match (components.next(), components.next(), components.next()) {
                (Some(Component::Normal(root)), Some(Component::Normal(_)), None)
                    if root == "sessions" || root == "persistent" => {}
                _ => return None,
            }
            Some(pid)
        })
        .collect()
}

/// Where this service starts numbering guest requests.
///
/// A guest answers a request id it has already served from memory, without
/// doing the work again, and a suspended sandbox keeps that memory across a
/// service restart. Each service therefore starts from its own random block.
/// Ids stay below 2^53, exact in JSON clients and in the session database.
fn first_job_id() -> Result<u64> {
    let mut block = [0_u8; 4];
    capsem_crypto::random::fill(&mut block).context("choose the first guest request id")?;
    Ok((u64::from(u32::from_le_bytes(block)) << 20) + 1)
}

/// Retire verified original startup processes before stale socket removal.
/// Failure preserves uncertainty and refuses to start over a live old owner.
pub(super) fn reap_orphan_capsem_processes(run_dir: &std::path::Path) -> Result<()> {
    orphans::retire(run_dir)
}

/// Kill every per-VM `capsem-process` the service has spawned.
///
/// Called from the graceful-shutdown path so a SIGTERM to capsem-service does
/// NOT orphan running guests. Without this, each service shutdown leaked one
/// `capsem-process` per live VM, which in turn held Apple VZ memory -- making
/// long test runs increasingly slow until boots timed out.
pub(super) async fn kill_all_vm_processes(state: &Arc<ServiceState>) -> Vec<String> {
    state.lifecycle.begin_shutdown();
    state.lifecycle.wait_for_launches().await;
    let targets: Vec<_> = state
        .instances
        .lock()
        .unwrap()
        .values()
        .map(|instance| {
            (
                instance.id.clone(),
                instance.generation,
                ShutdownMode::for_service_stop(instance.persistent),
            )
        })
        .collect();
    let mut deleted_ephemeral = Vec::new();
    for (id, generation, mode) in targets {
        match vm_lifecycle::shutdown_vm_process(state, &id, mode, Some(generation)).await {
            Ok(Some((directory, false, _))) => {
                match state
                    .off_worker(move |state| state.delete_session_dir(&directory))
                    .await
                    .and_then(|result| {
                        result.map_err(|error| AppError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                    }) {
                    Ok(()) => deleted_ephemeral.push(id),
                    Err(error) => {
                        tracing::warn!(id,error = %error.body.error,"service shutdown session cleanup failed");
                    }
                }
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(
                id,
                status = error.status.as_u16(),
                "service shutdown original child retirement failed"
            ),
        }
    }
    deleted_ephemeral
}

pub(super) async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to register SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await.ok();
    }
}

/// Find a sibling binary next to the current executable, falling back to
/// cache/target/cargo/debug/ for development builds.
pub(super) fn find_sibling_binary(name: &str) -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let directory = exe.parent().unwrap();
        // Cargo's deps directory contains test executables, never the native
        // companion cohort. A catalog fixture once planted a fake binary here.
        let directory = if directory.file_name().is_some_and(|part| part == "deps") {
            directory.parent().unwrap_or(directory)
        } else {
            directory
        };
        let sibling = directory.join(name);
        if sibling.exists() {
            return sibling;
        }
    }
    PathBuf::from(format!("cache/target/cargo/debug/{name}"))
}

/// Open a log file for a companion process, returning Stdio handles for stdout and stderr.
/// Falls back to null if the file cannot be opened.
pub(super) fn companion_stdio(log_path: &std::path::Path) -> (std::process::Stdio, std::process::Stdio) {
    match std::fs::OpenOptions::new().create(true).append(true).open(log_path) {
        Ok(f) => {
            let stdout = f
                .try_clone()
                .map(std::process::Stdio::from)
                .unwrap_or_else(|_| std::process::Stdio::null());
            let stderr = std::process::Stdio::from(f);
            (stdout, stderr)
        }
        Err(_) => (std::process::Stdio::null(), std::process::Stdio::null()),
    }
}

/// Directory for companion process logs (gateway.log, tray.log).
///
/// Tests set CAPSEM_RUN_DIR for isolation; when it is set, keep logs under
/// that run_dir so parallel test workers do not trample each other's
/// gateway.log in the shared per-user location.
pub(super) fn companion_log_dir(run_dir: &std::path::Path, isolated_run_dir: bool) -> PathBuf {
    if isolated_run_dir {
        return run_dir.join("logs");
    }
    // ~/Library/Logs is where macOS keeps per-user logs and where the
    // LaunchAgent writes service.log. Elsewhere it is not a convention, so
    // the companions log beside the rest of Capsem's per-user state.
    #[cfg(target_os = "macos")]
    {
        std::env::var("HOME")
            .map(|h| std::path::PathBuf::from(h).join("Library/Logs/capsem"))
            .unwrap_or_else(|_| run_dir.join("logs"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        capsem_foundation::paths::capsem_logs_dir()
    }
}

/// Spawn the gateway and tray as child processes of the service.
pub(super) async fn spawn_companions(
    state: Arc<ServiceState>,
    service_sock: &std::path::Path,
    run_dir: &std::path::Path,
    gateway_bin: Option<PathBuf>,
    gateway_port: Option<u16>,
    tray_bin: Option<PathBuf>,
) -> Vec<tokio::process::Child> {
    // tray_bin is only consumed by the tray-spawn block below, which exists
    // on macOS and Linux. Elsewhere the parameter is intentionally unused --
    // silence the warning without breaking the platform-agnostic signature.
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = tray_bin;

    let mut children = Vec::new();

    let log_dir = companion_log_dir(run_dir, std::env::var_os("CAPSEM_RUN_DIR").is_some());
    let _ = std::fs::create_dir_all(&log_dir);

    // 1. Spawn capsem-gateway (TCP reverse proxy -> UDS)
    let gateway_bin = gateway_bin.unwrap_or_else(|| find_sibling_binary("capsem-gateway"));
    let (gw_out, gw_err) = companion_stdio(&log_dir.join("gateway.log"));
    info!(binary = %gateway_bin.display(), "spawning capsem-gateway");

    let mut gw_cmd = tokio::process::Command::new(&gateway_bin);
    telemetry_export::gateway::strip_collector_environment(&mut gw_cmd);
    let (grant_server, grant_client) = match capsem_foundation::unix::fd::connected_unix_pair() {
        Ok(pair) => pair,
        Err(error) => {
            warn!(%error, "failed to create gateway descriptor grant channel");
            return children;
        }
    };
    gw_cmd.arg("--uds-path").arg(service_sock);
    gw_cmd.arg("--service-grant-stdin");
    gw_cmd.stdin(std::process::Stdio::from(std::os::fd::OwnedFd::from(grant_client)));
    // Pin the gateway to the service's run_dir so gateway.{token,port,pid} land
    // in the same place we poll for them below and the same place clients read.
    gw_cmd.arg("--run-dir").arg(run_dir);
    // Parent-watch: the gateway exits the moment we die, even if we die
    // ungracefully (SIGKILL/OOM). capsem-guard enforces this on the gateway
    // side; we just have to hand it our PID.
    gw_cmd.arg("--parent-pid").arg(std::process::id().to_string());
    if let Some(port) = gateway_port {
        gw_cmd.arg("--port").arg(port.to_string());
    }
    let gateway_span = tracing::debug_span!(
        target: "capsem.launch",
        capsem_foundation::telemetry::LAUNCH_GATEWAY_SPAN,
        status = tracing::field::Empty,
    );
    match gateway_span.in_scope(|| gw_cmd.stdout(gw_out).stderr(gw_err).kill_on_drop(true).spawn()) {
        Ok(child) => {
            info!(pid = child.id(), "capsem-gateway spawned");
            children.push(child);
            tokio::spawn(async move {
                if let Err(error) = crate::gateway_grant::serve(grant_server, state).await {
                    tracing::debug!(%error, "gateway descriptor grant channel closed");
                }
            });

            // Wait for gateway to write token + port files (up to 5s)
            let token_path = run_dir.join("gateway.token");
            let port_path = run_dir.join("gateway.port");
            let preview_port_path = run_dir.join("preview.port");
            {
                let tp = token_path.clone();
                let pp = port_path.clone();
                let ppp = preview_port_path.clone();
                let _ = capsem_foundation::poll::poll_until(
                    capsem_foundation::poll::PollOpts::new("gateway-ready", std::time::Duration::from_secs(5)),
                    || {
                        let tp = tp.clone();
                        let pp = pp.clone();
                        let ppp = ppp.clone();
                        async move {
                            if gateway_runtime_ready(&tp, &pp, &ppp) {
                                Some(())
                            } else {
                                None
                            }
                        }
                    },
                )
                .instrument(gateway_span.clone())
                .await;
            }
            if gateway_runtime_ready(&token_path, &port_path, &preview_port_path) {
                gateway_span.record("status", "ok");
            } else {
                gateway_span.record("status", "error");
            }

            // 2. Spawn capsem-tray (macOS menu bar, Linux system tray) -- only
            // after gateway ready. On a Linux host with no graphical session
            // the tray exits 0 by itself.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if token_path.exists() {
                let tray_bin = tray_bin.unwrap_or_else(|| find_sibling_binary("capsem-tray"));
                let (tray_out, tray_err) = companion_stdio(&log_dir.join("tray.log"));
                info!(binary = %tray_bin.display(), "spawning capsem-tray");
                match tokio::process::Command::new(&tray_bin)
                    .arg("--parent-pid")
                    .arg(std::process::id().to_string())
                    .stdout(tray_out)
                    .stderr(tray_err)
                    .kill_on_drop(true)
                    .spawn()
                {
                    Ok(child) => {
                        info!(pid = child.id(), "capsem-tray spawned");
                        children.push(child);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "failed to spawn capsem-tray (non-fatal)");
                    }
                }
            }
        }
        Err(e) => {
            gateway_span.record("status", "error");
            tracing::warn!(error = %e, "failed to spawn capsem-gateway (non-fatal)");
        }
    }

    children
}

fn gateway_runtime_ready(
    token_path: &std::path::Path,
    port_path: &std::path::Path,
    preview_path: &std::path::Path,
) -> bool {
    let Ok(token) = std::fs::read_to_string(token_path) else {
        return false;
    };
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return false;
    }
    [port_path, preview_path].into_iter().all(|path| {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|value| value.trim().parse::<u16>().ok())
            .is_some_and(|port| port != 0)
    })
}

fn remove_gateway_runtime_files(run_dir: &std::path::Path) {
    for name in ["gateway.token", "gateway.port", "gateway.pid", "preview.port"] {
        let path = run_dir.join(name);
        if let Err(error) = std::fs::remove_file(&path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                warn!(path = %path.display(), %error, "failed to remove gateway runtime file");
            }
        }
    }
}

/// Remove the sentinels capsem-process writes beside its socket: `.launched`
/// once the VM is running and `.ready` once the guest handshake completed.
pub(crate) fn remove_instance_sentinels(uds_path: &std::path::Path) {
    let _ = std::fs::remove_file(uds_path.with_extension("ready"));
    let _ = std::fs::remove_file(uds_path.with_extension("launched"));
}
