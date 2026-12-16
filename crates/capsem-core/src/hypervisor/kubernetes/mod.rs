//! Experimental library-only Kubernetes sandbox backend implementing Capsem's
//! [`Hypervisor`] and [`VmHandle`] traits.
//!
//! Not yet wired into `capsem-process`, `capsem-service`, or the CLI. Runs each Capsem
//! session as an ephemeral, Pod-Security-`restricted` Kubernetes Pod isolated by an
//! allowlisted sandboxed `RuntimeClass` (`gvisor` `runsc` or `kata-clh` by default),
//! paired with per-session zero-RBAC `ServiceAccount` identity, an unconditional
//! per-session deny `NetworkPolicy`, and a conditional allow `NetworkPolicy` (which
//! require a `NetworkPolicy`-enforcing CNI plugin such as Cilium or Calico).

pub mod config;
pub mod manifest;
pub mod serial;

mod client;
mod logs;
mod monitor;
mod status;
mod transport;
mod validation;

#[cfg(test)]
mod tests;

use std::any::Any;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::hypervisor::{Hypervisor, SerialConsole, VmHandle, VsockConnection};
use crate::vm::config::VmConfig;
use crate::vm::VmState;

pub use self::config::{
    parse_k8s_quantity_bytes, sanitize_pod_name, validate_api_url, validate_digest_pinned_image, validate_dns_label,
    validate_dns_subdomain, validate_gateway_url, validate_k8s_label_key, validate_k8s_label_value,
    validate_session_id, KubernetesConfig, KubernetesRuntime, PodToleration, DEFAULT_ACTIVE_DEADLINE_SECS,
    DEFAULT_EPHEMERAL_STORAGE_LIMIT, DEFAULT_GATEWAY_NAMESPACE, DEFAULT_NAMESPACE,
    DEFAULT_TERMINATION_GRACE_PERIOD_SECS, DEFAULT_TMP_SIZE_LIMIT, DEFAULT_WORKSPACE_SIZE_LIMIT,
    MAX_EPHEMERAL_STORAGE_BYTES, MAX_SANDBOX_CPU_COUNT, MAX_SANDBOX_RAM_MIB, MIN_APP_RAM_RESERVE_MIB,
    MIN_SANDBOX_RAM_MIB, SANDBOX_NON_ROOT_UID,
};
pub use self::manifest::{
    synthesize_sandbox_bundle, PodManifestBundle, LABEL_QUARANTINED, LABEL_RUNTIME, LABEL_SESSION,
};
pub use self::serial::KubernetesSerialConsole;
pub use self::status::pod_phase_to_vm_state;

use self::client::{CreatedBundleUids, KubeApiClient};
use self::logs::LogCursor;
use self::monitor::{run_log_pump, run_status_watcher, sync_logs_once};
use self::status::PodObservation;

/// Persistent single-worker Tokio runtime backing **all** Kubernetes backend HTTP I/O
/// (both asynchronous inherent methods and synchronous [`Hypervisor`] / [`VmHandle`] calls).
///
/// Routing every HTTP future onto this single runtime keeps `reqwest::Client`'s pooled
/// connections bound to one live reactor, even when a caller mixes async `boot_session()`
/// with synchronous `VmHandle::stop()`.
struct DedicatedIoRuntime(Option<tokio::runtime::Runtime>);

impl DedicatedIoRuntime {
    fn new() -> Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("capsem-k8s-io")
            .enable_all()
            .build()
            .context("failed to build dedicated tokio runtime for kubernetes backend")?;
        Ok(Self(Some(rt)))
    }

    fn handle(&self) -> &tokio::runtime::Handle {
        self.0
            .as_ref()
            .expect("DedicatedIoRuntime is alive until Drop")
            .handle()
    }

    fn block_on<F: std::future::Future>(&self, fut: F) -> F::Output {
        self.0
            .as_ref()
            .expect("DedicatedIoRuntime is alive until Drop")
            .block_on(fut)
    }
}

impl Drop for DedicatedIoRuntime {
    fn drop(&mut self) {
        if let Some(rt) = self.0.take() {
            // Non-blocking shutdown so dropping a handle inside another Tokio runtime never panics.
            rt.shutdown_background();
        }
    }
}

type SharedIoRuntime = Arc<Mutex<Option<Arc<DedicatedIoRuntime>>>>;

fn get_or_init_io_runtime(slot: &SharedIoRuntime) -> Result<Arc<DedicatedIoRuntime>> {
    let mut guard = slot
        .lock()
        .map_err(|_| anyhow::anyhow!("kubernetes backend runtime lock poisoned"))?;
    if let Some(rt) = guard.as_ref() {
        return Ok(Arc::clone(rt));
    }
    let rt = Arc::new(DedicatedIoRuntime::new()?);
    *guard = Some(Arc::clone(&rt));
    drop(guard);
    Ok(rt)
}

struct AbortOnDrop(Option<tokio::task::AbortHandle>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// Execute an async future on the backend's dedicated I/O runtime, aborting it if the
/// caller drops the returned future.
async fn run_on_io_runtime<F, T>(slot: &SharedIoRuntime, fut: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>> + Send + 'static,
    T: Send + 'static,
{
    let rt = get_or_init_io_runtime(slot)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let join = rt.handle().spawn(async move {
        let _ = tx.send(fut.await);
    });
    let mut guard = AbortOnDrop(Some(join.abort_handle()));
    let result = rx
        .await
        .map_err(|_| anyhow::anyhow!("kubernetes backend I/O task terminated unexpectedly"))?;
    guard.0 = None;
    result
}

#[derive(Debug, Clone)]
pub(super) struct LifecycleState {
    expected_uid: Option<String>,
    state: VmState,
    stop_reason: Option<String>,
    teardown_error: Option<String>,
    waiting_reason: Option<String>,
    quarantine_reason: Option<String>,
    pub(super) stopping: bool,
    pub(super) terminal: bool,
    pub(super) replaced: bool,
    pub(super) disappeared: bool,
    generation: u64,
}

impl LifecycleState {
    fn new(expected_uid: Option<String>, obs: &PodObservation) -> Self {
        let mut init = Self {
            expected_uid,
            state: VmState::Booting,
            stop_reason: None,
            teardown_error: None,
            waiting_reason: None,
            quarantine_reason: None,
            stopping: false,
            terminal: false,
            replaced: false,
            disappeared: false,
            generation: 0,
        };
        init.apply_observation(None, obs.clone());
        init
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Apply a freshly polled or watched observation monotonically if `expected_generation`
    /// still matches and teardown has not begun.
    ///
    /// Every accepted observation increments `generation` so an older in-flight `GET`
    /// completing after a newer watch event cannot regress state. An observation carrying a
    /// different Pod UID marks the original Pod as replaced (even after teardown or terminal
    /// state) so a retained handle never reads a replacement Pod's logs, while preserving any
    /// existing `stop_reason` and terminal state.
    pub(super) fn apply_observation(&mut self, expected_generation: Option<u64>, obs: PodObservation) -> VmState {
        self.try_apply_observation(expected_generation, obs).0
    }

    /// Like [`Self::apply_observation`], also returning `true` when the observation was
    /// committed (rather than rejected as stale or post-terminal).
    pub(super) fn try_apply_observation(
        &mut self,
        expected_generation: Option<u64>,
        obs: PodObservation,
    ) -> (VmState, bool) {
        if let (Some(expected), Some(observed)) = (self.expected_uid.as_deref(), obs.uid.as_deref()) {
            if observed != expected {
                if !self.replaced {
                    self.generation = self.generation.saturating_add(1);
                }
                self.replaced = true;
                if self.stop_reason.is_none() {
                    self.stop_reason = Some("pod was replaced by a newer UID".to_string());
                }
                if !self.stopping && !self.terminal {
                    self.terminal = true;
                    self.state = VmState::Stopped;
                    self.waiting_reason = None;
                }
                return (self.state, true);
            }
        }
        if self.stopping || self.terminal {
            if obs.disappeared && !self.disappeared {
                self.disappeared = true;
                self.generation = self.generation.saturating_add(1);
            }
            return (self.state, false);
        }
        if let Some(gen_id) = expected_generation {
            if self.generation != gen_id {
                return (self.state, false);
            }
        }
        if obs.disappeared {
            self.disappeared = true;
        }
        self.generation = self.generation.saturating_add(1);
        self.state = obs.state;
        self.waiting_reason = obs.waiting_reason;
        if matches!(obs.state, VmState::Stopped | VmState::Error) {
            self.terminal = true;
            self.waiting_reason = None;
            if self.stop_reason.is_none() {
                self.stop_reason = obs.terminal_reason;
            }
        }
        (self.state, true)
    }
}

/// Resets `TeardownState` to `Idle` if the spawned teardown task terminates without publishing
/// an outcome (for example, on panic or runtime cancellation) so `stop_async()` never wedges.
struct TeardownTaskGuard {
    teardown: Arc<Mutex<TeardownState>>,
    lifecycle: Arc<Mutex<LifecycleState>>,
    disarmed: bool,
}

impl TeardownTaskGuard {
    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for TeardownTaskGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        if let Ok(mut guard) = self.lifecycle.lock() {
            if guard.teardown_error.is_none() {
                guard.teardown_error = Some("kubernetes teardown task terminated unexpectedly".to_string());
            }
        }
        if let Ok(mut guard) = self.teardown.lock() {
            if !matches!(*guard, TeardownState::Completed) {
                *guard = TeardownState::Idle;
            }
        }
    }
}

/// Armed ownership guard for a freshly created bundle.
///
/// Transferred directly across `boot_session`'s `oneshot` channel so that dropping the caller
/// either before *or* after `tx.send()` succeeds (while still unread in the channel) spawns
/// fail-closed `delete_bundle` cleanup on `DedicatedIoRuntime` while keeping the runtime alive.
struct ProvisionedBundleGuard(
    Option<(
        Arc<DedicatedIoRuntime>,
        KubeApiClient,
        PodManifestBundle,
        CreatedBundleUids,
        PodObservation,
    )>,
);

impl ProvisionedBundleGuard {
    fn set_observation(&mut self, obs: PodObservation) {
        if let Some(inner) = self.0.as_mut() {
            inner.4 = obs;
        }
    }

    fn into_parts(mut self) -> (CreatedBundleUids, PodObservation) {
        let (_, _, _, uids, obs) = self.0.take().expect("ProvisionedBundleGuard consumed once");
        (uids, obs)
    }
}

impl Drop for ProvisionedBundleGuard {
    fn drop(&mut self) {
        if let Some((rt, client, bundle, uids, _)) = self.0.take() {
            let keep_rt = Arc::clone(&rt);
            rt.handle().spawn(async move {
                let _keep_rt = keep_rt;
                if let Err(err) = client.delete_bundle(&bundle, &uids).await {
                    tracing::warn!(
                        pod = %bundle.pod_name,
                        error = %err,
                        "failed to clean up sandbox bundle after cancelled boot_session"
                    );
                }
            });
        }
    }
}

enum TeardownState {
    Idle,
    InFlight(tokio::sync::watch::Receiver<Option<std::result::Result<(), String>>>),
    Completed,
}

/// [`Hypervisor`] implementation that provisions Capsem sandboxes as Kubernetes Pods.
#[derive(Clone)]
pub struct KubernetesHypervisor {
    config: KubernetesConfig,
    client: KubeApiClient,
    io_runtime: SharedIoRuntime,
}

impl fmt::Debug for KubernetesHypervisor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubernetesHypervisor")
            .field("config", &self.config)
            .field("client", &self.client)
            .finish()
    }
}

impl KubernetesHypervisor {
    /// Create a validated Kubernetes hypervisor backend.
    pub fn new(config: KubernetesConfig) -> Result<Self> {
        let client = KubeApiClient::from_config(&config)?;
        Ok(Self {
            config,
            client,
            io_runtime: Arc::new(Mutex::new(None)),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_termination_wait(mut self, wait: Duration) -> Self {
        self.client = self.client.with_termination_wait(wait);
        self
    }

    /// Return the backend's immutable [`KubernetesConfig`].
    pub fn config(&self) -> &KubernetesConfig {
        &self.config
    }

    /// Provision a new sandbox Pod for an explicit `session_id` asynchronously.
    ///
    /// Cancellation-safe: provisioning executes on the dedicated I/O runtime; if the caller
    /// drops the returned future mid-flight after creating the bundle (or before consuming the
    /// ready handle), the guard schedules fail-closed `delete_bundle` cleanup on that runtime.
    ///
    /// Note: `vsock_ports` must be empty, and the returned `vsock_rx` sender is dropped
    /// immediately so `vsock_rx.recv().await` returns `None` instead of hanging callers
    /// expecting virtio-vsock connections.
    pub async fn boot_session(
        &self,
        session_id: &str,
        vm_config: &VmConfig,
        vsock_ports: &[u32],
    ) -> Result<(KubernetesPodHandle, mpsc::UnboundedReceiver<VsockConnection>)> {
        let bundle = synthesize_sandbox_bundle(&self.config, session_id, vm_config, vsock_ports)?;
        let serial = Arc::new(KubernetesSerialConsole::new(vm_config.serial_log.clone()));
        let rt = get_or_init_io_runtime(&self.io_runtime)?;

        let (tx, rx) = tokio::sync::oneshot::channel::<Result<ProvisionedBundleGuard>>();
        let client = self.client.clone();
        let bundle_for_task = bundle.clone();
        let rt_for_task = Arc::clone(&rt);
        rt.handle().spawn(async move {
            let keep_rt = rt_for_task;
            match client.create_bundle(&bundle_for_task).await {
                Ok(uids) => {
                    let mut guard = ProvisionedBundleGuard(Some((
                        Arc::clone(&keep_rt),
                        client.clone(),
                        bundle_for_task.clone(),
                        uids,
                        PodObservation::unknown(),
                    )));
                    if tx.is_closed() {
                        drop(guard);
                        return;
                    }
                    let initial_obs = match client
                        .get_pod_status(&bundle_for_task.namespace, &bundle_for_task.pod_name)
                        .await
                    {
                        Ok(obs) => obs,
                        Err(err) => {
                            tracing::warn!(
                                pod = %bundle_for_task.pod_name,
                                error = %err,
                                "initial GET Pod failed after bundle creation; reporting Unknown state"
                            );
                            PodObservation::unknown()
                        }
                    };
                    guard.set_observation(initial_obs);
                    // Dropping `guard` on `Err` (closed receiver) or on unread `rx` drop triggers cleanup.
                    let _ = tx.send(Ok(guard));
                }
                Err(err) => {
                    let _ = tx.send(Err(err));
                }
            }
        });

        let (uids, initial_obs) = rx
            .await
            .map_err(|_| anyhow::anyhow!("kubernetes provisioning task terminated unexpectedly"))??
            .into_parts();

        let initial_rv = initial_obs
            .resource_version
            .clone()
            .or_else(|| uids.pod_resource_version.clone());
        let lifecycle = Arc::new(Mutex::new(LifecycleState::new(uids.pod_uid.clone(), &initial_obs)));
        let log_cursor = Arc::new(tokio::sync::Mutex::new(LogCursor::default()));
        let shutdown = CancellationToken::new();

        let watch_task = rt.handle().spawn(run_status_watcher(
            self.client.clone(),
            bundle.namespace.clone(),
            bundle.pod_name.clone(),
            initial_rv,
            Arc::clone(&lifecycle),
            shutdown.clone(),
        ));
        let log_task = rt.handle().spawn(run_log_pump(
            self.client.clone(),
            bundle.namespace.clone(),
            bundle.pod_name.clone(),
            Arc::clone(&serial),
            Arc::clone(&log_cursor),
            Arc::clone(&lifecycle),
            shutdown.clone(),
        ));

        let (vsock_tx, vsock_rx) = mpsc::unbounded_channel();
        // Drop immediately so callers awaiting virtio-vsock connections fail fast instead of hanging.
        drop(vsock_tx);

        let handle = KubernetesPodHandle {
            bundle,
            uids,
            client: self.client.clone(),
            io_runtime: Arc::clone(&self.io_runtime),
            lifecycle,
            log_cursor,
            serial,
            shutdown,
            monitor_tasks: Arc::new(Mutex::new(vec![watch_task, log_task])),
            teardown: Arc::new(Mutex::new(TeardownState::Idle)),
        };
        Ok((handle, vsock_rx))
    }
}

impl Hypervisor for KubernetesHypervisor {
    fn boot(
        &self,
        config: &VmConfig,
        vsock_ports: &[u32],
    ) -> Result<(Box<dyn VmHandle>, mpsc::UnboundedReceiver<VsockConnection>)> {
        let session_id = capsem_crypto::uuid_v4().simple().to_string();
        let (handle, rx) = run_blocking(&self.io_runtime, self.boot_session(&session_id, config, vsock_ports))?;
        Ok((Box::new(handle), rx))
    }
}

/// Handle to a running Kubernetes sandbox Pod.
///
/// Background `watch=true` and `follow=true` tasks on the dedicated I/O runtime keep
/// [`VmHandle::state`], [`VmHandle::stop_reason`], and [`VmHandle::serial`] updated
/// without requiring callers to downcast `Box<dyn VmHandle>`. Dropping the handle cancels
/// those background tasks without stopping the Pod (call `stop()` / `stop_async()`
/// explicitly to delete the Pod and its session resources).
pub struct KubernetesPodHandle {
    bundle: PodManifestBundle,
    uids: CreatedBundleUids,
    client: KubeApiClient,
    io_runtime: SharedIoRuntime,
    lifecycle: Arc<Mutex<LifecycleState>>,
    log_cursor: Arc<tokio::sync::Mutex<LogCursor>>,
    serial: Arc<KubernetesSerialConsole>,
    shutdown: CancellationToken,
    monitor_tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    teardown: Arc<Mutex<TeardownState>>,
}

impl Drop for KubernetesPodHandle {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl fmt::Debug for KubernetesPodHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubernetesPodHandle")
            .field("session_id", &self.bundle.session_id)
            .field("namespace", &self.bundle.namespace)
            .field("pod_name", &self.bundle.pod_name)
            .field("state", &self.state())
            .field("quarantine_reason", &self.quarantine_reason())
            .field("stop_reason", &self.stop_reason())
            .finish()
    }
}

impl KubernetesPodHandle {
    /// Return the synthesized Kubernetes manifest bundle backing this sandbox.
    pub fn manifest_bundle(&self) -> &PodManifestBundle {
        &self.bundle
    }

    /// Return the sandbox Pod's Kubernetes name.
    pub fn pod_name(&self) -> &str {
        &self.bundle.pod_name
    }

    /// Return the sandbox Pod's Kubernetes namespace.
    pub fn namespace(&self) -> &str {
        &self.bundle.namespace
    }

    /// Return the Capsem session identifier for this Pod.
    pub fn session_id(&self) -> &str {
        &self.bundle.session_id
    }

    /// Return the captured Kubernetes `metadata.uid` of the Pod (always populated on
    /// successful creation, because bundle creation requires a non-empty `metadata.uid`).
    pub fn pod_uid(&self) -> Option<&str> {
        self.uids.pod_uid.as_deref()
    }

    #[cfg(test)]
    pub(super) fn lifecycle_generation(&self) -> u64 {
        self.lifecycle.lock().map(|g| g.generation()).unwrap_or(0)
    }

    /// Return the quarantine reason if this Pod has been network-quarantined.
    pub fn quarantine_reason(&self) -> Option<String> {
        self.lifecycle
            .lock()
            .ok()
            .and_then(|guard| guard.quarantine_reason.clone())
    }

    /// Return the most recent teardown failure message, if `stop_async()` / `stop()` failed
    /// (kept separate from [`VmHandle::stop_reason`] so cleanup errors never overwrite a
    /// genuine Pod termination reason such as `OOMKilled`).
    pub fn teardown_error(&self) -> Option<String> {
        self.lifecycle
            .lock()
            .ok()
            .and_then(|guard| guard.teardown_error.clone())
    }

    /// Return the most recent non-terminal waiting diagnostic (e.g. `ImagePullBackOff`
    /// or `Unschedulable`), cleared automatically once the Pod starts running.
    pub fn waiting_reason(&self) -> Option<String> {
        self.lifecycle
            .lock()
            .ok()
            .and_then(|guard| guard.waiting_reason.clone())
    }

    /// Poll the Kubernetes API for the Pod's latest status and apply it monotonically.
    pub async fn refresh_state(&self) -> Result<VmState> {
        let gen_id = self
            .lifecycle
            .lock()
            .map_err(|_| anyhow::anyhow!("kubernetes lifecycle lock poisoned"))?
            .generation;
        let client = self.client.clone();
        let ns = self.bundle.namespace.clone();
        let pod = self.bundle.pod_name.clone();
        let obs = run_on_io_runtime(&self.io_runtime, async move { client.get_pod_status(&ns, &pod).await }).await?;
        let mut guard = self
            .lifecycle
            .lock()
            .map_err(|_| anyhow::anyhow!("kubernetes lifecycle lock poisoned"))?;
        Ok(guard.apply_observation(Some(gen_id), obs))
    }

    /// Perform a single-shot incremental, timestamp-deduplicated fetch from the Pod's `/log`
    /// subresource (up to 1 MiB per call, advancing via `sinceTime`) and publish newly seen
    /// bytes through [`SerialConsole`].
    ///
    /// Safe to invoke concurrently with itself or with the background `follow=true` log pump:
    /// both serialize emission through the shared `LogCursor` and commit cursor advancement
    /// only after durable log writes succeed.
    pub async fn sync_logs(&self) -> Result<usize> {
        let client = self.client.clone();
        let ns = self.bundle.namespace.clone();
        let pod = self.bundle.pod_name.clone();
        let serial = Arc::clone(&self.serial);
        let cursor = Arc::clone(&self.log_cursor);
        let lifecycle = Arc::clone(&self.lifecycle);
        run_on_io_runtime(&self.io_runtime, async move {
            sync_logs_once(&client, &ns, &pod, &serial, &cursor, &lifecycle, false).await
        })
        .await
    }

    /// Remove the Pod from the allow `NetworkPolicy` by labeling `capsem.dev/quarantined=true`
    /// (guarded by `metadata.uid` when captured).
    ///
    /// Note: On iptables-based CNIs without conntrack policy eviction, already-established
    /// TCP connections may persist until `stop_async()` / `stop()` deletes the Pod.
    pub async fn quarantine(&self, reason: impl Into<String>) -> Result<()> {
        let reason = reason.into();
        let client = self.client.clone();
        let ns = self.bundle.namespace.clone();
        let pod = self.bundle.pod_name.clone();
        let uid = self.uids.pod_uid.clone();
        run_on_io_runtime(&self.io_runtime, async move {
            client.quarantine_pod(&ns, &pod, uid.as_deref()).await
        })
        .await?;
        if let Ok(mut guard) = self.lifecycle.lock() {
            guard.quarantine_reason = Some(reason);
        }
        Ok(())
    }

    /// Async fail-closed teardown, serialized and cancellation-safe across callers.
    ///
    /// Executes once per active attempt on the dedicated I/O runtime (retaining the runtime
    /// until cleanup completes): marks stopping, performs a brief best-effort log drain,
    /// cancels background monitor tasks, flushes the serial log off-worker, and runs
    /// ordered `delete_bundle`. Concurrent callers await the same in-flight teardown attempt;
    /// dropping a caller's future does not abort an in-progress deletion. Once teardown
    /// succeeds, subsequent calls return `Ok(())`; after a failure, retrying launches a new
    /// attempt.
    pub async fn stop_async(&self) -> Result<()> {
        let existing = {
            let guard = self
                .teardown
                .lock()
                .map_err(|_| anyhow::anyhow!("kubernetes teardown lock poisoned"))?;
            match &*guard {
                TeardownState::Completed => Some(None),
                TeardownState::InFlight(rx) => Some(Some(rx.clone())),
                TeardownState::Idle => None,
            }
        };
        if let Some(maybe_rx) = existing {
            return match maybe_rx {
                None => Ok(()),
                Some(rx) => wait_for_teardown(rx).await,
            };
        }

        let rt = get_or_init_io_runtime(&self.io_runtime)?;
        let (rx, tx_opt) = {
            let mut guard = self
                .teardown
                .lock()
                .map_err(|_| anyhow::anyhow!("kubernetes teardown lock poisoned"))?;
            match &*guard {
                TeardownState::Completed => return Ok(()),
                TeardownState::InFlight(rx) => (rx.clone(), None),
                TeardownState::Idle => {
                    let (tx, rx) = tokio::sync::watch::channel(None);
                    *guard = TeardownState::InFlight(rx.clone());
                    drop(guard);
                    (rx, Some(tx))
                }
            }
        };

        if let Some(tx) = tx_opt {
            if let Ok(mut guard) = self.lifecycle.lock() {
                guard.stopping = true;
                guard.generation = guard.generation.saturating_add(1);
                if guard.state != VmState::Stopped {
                    guard.state = VmState::Stopping;
                }
            }
            let keep_rt = Arc::clone(&rt);
            let client = self.client.clone();
            let bundle = self.bundle.clone();
            let uids = self.uids.clone();
            let serial = Arc::clone(&self.serial);
            let cursor = Arc::clone(&self.log_cursor);
            let lifecycle = Arc::clone(&self.lifecycle);
            let shutdown = self.shutdown.clone();
            let monitor_tasks = Arc::clone(&self.monitor_tasks);
            let teardown = Arc::clone(&self.teardown);
            let mut task_guard = TeardownTaskGuard {
                teardown: Arc::clone(&teardown),
                lifecycle: Arc::clone(&lifecycle),
                disarmed: false,
            };
            rt.handle().spawn(async move {
                let _keep_rt = keep_rt;
                let already_closed = lifecycle.lock().is_ok_and(|g| g.replaced || g.disappeared);
                let mut already_quarantined = false;
                let mut uid_mismatch_err: Option<String> = None;
                let can_drain = if already_closed {
                    false
                } else if uids.pod_uid.is_some() {
                    match client
                        .patch_quarantine_inner(&bundle.namespace, &bundle.pod_name, uids.pod_uid.as_deref(), true)
                        .await
                    {
                        client::PatchOutcome::Applied => {
                            already_quarantined = true;
                            true
                        }
                        client::PatchOutcome::NotFound => {
                            already_quarantined = true;
                            if let Ok(mut guard) = lifecycle.lock() {
                                guard.disappeared = true;
                            }
                            false
                        }
                        client::PatchOutcome::UidMismatch(msg) => {
                            if let Ok(mut guard) = lifecycle.lock() {
                                guard.replaced = true;
                                if guard.stop_reason.is_none() {
                                    guard.stop_reason = Some("pod was replaced by a newer UID".to_string());
                                }
                            }
                            uid_mismatch_err = Some(format!(
                                "refusing to tear down replaced sandbox Pod '{}': {msg}",
                                bundle.pod_name
                            ));
                            false
                        }
                        client::PatchOutcome::Failed(err) => {
                            already_quarantined = true;
                            tracing::warn!(
                                pod = %bundle.pod_name,
                                error = %err,
                                "failed to quarantine Pod prior to deletion; skipping unverified final log drain and removing allow NetworkPolicy while keeping unconditional deny policy active"
                            );
                            false
                        }
                    }
                } else {
                    true
                };
                if can_drain {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(250),
                        sync_logs_once(
                            &client,
                            &bundle.namespace,
                            &bundle.pod_name,
                            &serial,
                            &cursor,
                            &lifecycle,
                            true,
                        ),
                    )
                    .await;
                }
                shutdown.cancel();
                let tasks = monitor_tasks
                    .lock()
                    .map(|mut guard| std::mem::take(&mut *guard))
                    .unwrap_or_default();
                for task in tasks {
                    let _ = tokio::time::timeout(Duration::from_millis(500), task).await;
                }
                let _ = serial.flush_async().await;

                let outcome = if let Some(msg) = uid_mismatch_err {
                    Err(msg)
                } else if already_quarantined {
                    client
                        .delete_bundle_after_quarantine(&bundle, &uids)
                        .await
                        .map_err(|e| e.to_string())
                } else {
                    client.delete_bundle(&bundle, &uids).await.map_err(|e| e.to_string())
                };
                match &outcome {
                    Ok(()) => {
                        if let Ok(mut guard) = lifecycle.lock() {
                            guard.state = VmState::Stopped;
                            guard.terminal = true;
                            guard.waiting_reason = None;
                            guard.teardown_error = None;
                        }
                        if let Ok(mut guard) = teardown.lock() {
                            *guard = TeardownState::Completed;
                        }
                    }
                    Err(msg) => {
                        if let Ok(mut guard) = lifecycle.lock() {
                            if guard.state != VmState::Stopped {
                                guard.state = VmState::Error;
                                guard.terminal = true;
                            }
                            guard.teardown_error = Some(msg.clone());
                        }
                        if let Ok(mut guard) = teardown.lock() {
                            if !matches!(*guard, TeardownState::Completed) {
                                *guard = TeardownState::Idle;
                            }
                        }
                    }
                }
                task_guard.disarm();
                let _ = tx.send(Some(outcome));
            });
        }

        wait_for_teardown(rx).await
    }
}

impl VmHandle for KubernetesPodHandle {
    fn stop(&self) -> Result<()> {
        run_blocking(&self.io_runtime, self.stop_async())
    }

    fn state(&self) -> VmState {
        self.lifecycle
            .lock()
            .map(|guard| guard.state)
            .unwrap_or(VmState::Unknown)
    }

    fn stop_reason(&self) -> Option<String> {
        self.lifecycle.lock().ok().and_then(|guard| guard.stop_reason.clone())
    }

    fn serial(&self) -> &dyn SerialConsole {
        self.serial.as_ref()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

async fn wait_for_teardown(
    mut rx: tokio::sync::watch::Receiver<Option<std::result::Result<(), String>>>,
) -> Result<()> {
    loop {
        if let Some(res) = rx.borrow_and_update().clone() {
            return res.map_err(|msg| anyhow::anyhow!("{msg}"));
        }
        if rx.changed().await.is_err() {
            anyhow::bail!("kubernetes teardown task terminated unexpectedly");
        }
    }
}

/// Drive a future synchronously on the backend's dedicated single-worker Tokio runtime.
///
/// On a `multi_thread` Tokio runtime this calls `tokio::task::block_in_place` so other
/// worker threads continue making progress. On a `current_thread` Tokio runtime this runs
/// the future on the dedicated I/O runtime via a scoped thread, which blocks the caller's
/// single executor thread until completion; callers on `current_thread` runtimes whose
/// tasks must make progress concurrently (for example an in-process mock server hosted on
/// the same runtime) must use `boot_session()` / `stop_async()` instead.
fn run_blocking<F, T>(io_runtime: &SharedIoRuntime, fut: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>> + Send,
    T: Send,
{
    let rt = get_or_init_io_runtime(io_runtime)?;
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| {
                std::thread::scope(|scope| {
                    scope
                        .spawn(|| rt.block_on(fut))
                        .join()
                        .map_err(|_| anyhow::anyhow!("kubernetes backend worker thread panicked"))?
                })
            })
        }
        Ok(_) => std::thread::scope(|scope| {
            scope
                .spawn(|| rt.block_on(fut))
                .join()
                .map_err(|_| anyhow::anyhow!("kubernetes backend worker thread panicked"))?
        }),
        Err(_) => rt.block_on(fut),
    }
}
