//! Kubernetes sandbox backend implementing Capsem's [`Hypervisor`] and [`VmHandle`] traits.
//!
//! Runs each Capsem session as an ephemeral, Pod-Security-`restricted` Kubernetes Pod
//! isolated by a sandboxed `RuntimeClass` (gVisor `runsc` in `systrap` mode by default,
//! requiring zero `/dev/kvm` or host CPU virtualization access; or Kata `kata-clh` on
//! bare metal), paired with per-session default-deny and quarantine `NetworkPolicy`
//! resources and zero-RBAC `ServiceAccount` identity.

pub mod config;
pub mod manifest;
pub mod serial;

mod client;

#[cfg(test)]
mod tests;

use std::any::Any;
use std::fmt;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use tokio::sync::mpsc;

use crate::hypervisor::{Hypervisor, SerialConsole, VmHandle, VsockConnection};
use crate::vm::config::VmConfig;
use crate::vm::VmState;

pub use self::client::pod_phase_to_vm_state;
pub use self::config::{
    parse_k8s_quantity_bytes, sanitize_pod_name, validate_api_url, validate_digest_pinned_image, validate_dns_label,
    validate_dns_subdomain, validate_k8s_label_key, validate_k8s_label_value, KubernetesConfig, KubernetesRuntime,
    PodToleration, DEFAULT_ACTIVE_DEADLINE_SECS, DEFAULT_EPHEMERAL_STORAGE_LIMIT, DEFAULT_GATEWAY_NAMESPACE,
    DEFAULT_NAMESPACE, DEFAULT_TERMINATION_GRACE_PERIOD_SECS, DEFAULT_TMP_SIZE_LIMIT, DEFAULT_WORKSPACE_SIZE_LIMIT,
    MAX_SANDBOX_CPU_COUNT, MAX_SANDBOX_RAM_MIB, MIN_SANDBOX_RAM_MIB, SANDBOX_NON_ROOT_UID,
};
pub use self::manifest::{
    synthesize_sandbox_bundle, PodManifestBundle, LABEL_QUARANTINED, LABEL_RUNTIME, LABEL_SESSION,
};
pub use self::serial::KubernetesSerialConsole;

use self::client::KubeApiClient;

/// Persistent single-worker Tokio runtime backing synchronous [`Hypervisor::boot`] and
/// [`VmHandle::stop`] calls.
///
/// Using one lazily initialized dedicated runtime avoids deadlocking callers running on
/// single-worker or `current_thread` Tokio runtimes while keeping `reqwest::Client`'s
/// pooled connections bound to a single live reactor across boot and teardown.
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
    pub(crate) fn with_termination_wait(mut self, wait: std::time::Duration) -> Self {
        self.client = self.client.with_termination_wait(wait);
        self
    }

    /// Return the backend's immutable [`KubernetesConfig`].
    pub fn config(&self) -> &KubernetesConfig {
        &self.config
    }

    /// Provision a new sandbox Pod for an explicit `session_id` asynchronously.
    ///
    /// Note: The returned `vsock_rx` channel is an inactive stub retained for [`Hypervisor`]
    /// trait compatibility; Kubernetes sandboxes communicate with host-side gateways over
    /// TLS/HTTP (`egress_proxy_url` / `mcp_gateway_url`) rather than virtio-vsock.
    pub async fn boot_session(
        &self,
        session_id: &str,
        vm_config: &VmConfig,
        vsock_ports: &[u32],
    ) -> Result<(KubernetesPodHandle, mpsc::UnboundedReceiver<VsockConnection>)> {
        let bundle = synthesize_sandbox_bundle(&self.config, session_id, vm_config, vsock_ports)?;
        let serial = Arc::new(KubernetesSerialConsole::new(vm_config.serial_log.clone())?);
        self.client.create_bundle(&bundle).await?;

        let (initial_state, initial_reason) = self
            .client
            .get_pod_status(&bundle.namespace, &bundle.pod_name)
            .await
            .unwrap_or((VmState::Booting, None));

        let (_vsock_tx, vsock_rx) = mpsc::unbounded_channel();
        let handle = KubernetesPodHandle {
            bundle,
            client: self.client.clone(),
            io_runtime: Arc::clone(&self.io_runtime),
            state: Mutex::new(initial_state),
            stop_reason: Mutex::new(initial_reason),
            quarantine_reason: Mutex::new(None),
            log_cursor: Mutex::new(0),
            serial,
            _vsock_tx,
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
/// [`VmHandle::state`] returns the cached [`VmState`] updated by [`KubernetesHypervisor::boot_session`],
/// [`KubernetesPodHandle::refresh_state`], and [`KubernetesPodHandle::stop_async`]. Callers
/// monitoring long-running Pods should poll [`KubernetesPodHandle::refresh_state`].
pub struct KubernetesPodHandle {
    bundle: PodManifestBundle,
    client: KubeApiClient,
    io_runtime: SharedIoRuntime,
    state: Mutex<VmState>,
    stop_reason: Mutex<Option<String>>,
    quarantine_reason: Mutex<Option<String>>,
    log_cursor: Mutex<usize>,
    serial: Arc<KubernetesSerialConsole>,
    _vsock_tx: mpsc::UnboundedSender<VsockConnection>,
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

    /// Return the quarantine reason if this Pod has been network-quarantined.
    pub fn quarantine_reason(&self) -> Option<String> {
        self.quarantine_reason.lock().ok().and_then(|guard| guard.clone())
    }

    /// Poll the Kubernetes API for the Pod's latest phase and update cached [`VmState`].
    pub async fn refresh_state(&self) -> Result<VmState> {
        let (state, reason) = self
            .client
            .get_pod_status(&self.bundle.namespace, &self.bundle.pod_name)
            .await?;
        if let Ok(mut guard) = self.state.lock() {
            *guard = state;
        }
        if let Some(reason) = reason {
            if let Ok(mut guard) = self.stop_reason.lock() {
                if guard.is_none() {
                    *guard = Some(reason);
                }
            }
        }
        Ok(state)
    }

    /// Incrementally fetch new bytes from the Pod's bounded `/log` snapshot (up to 1 MiB)
    /// and publish only newly appended bytes through [`SerialConsole`].
    pub async fn sync_logs(&self) -> Result<usize> {
        let bytes = self
            .client
            .fetch_pod_logs(&self.bundle.namespace, &self.bundle.pod_name)
            .await?;
        let mut cursor = self
            .log_cursor
            .lock()
            .map_err(|_| anyhow::anyhow!("kubernetes log cursor lock poisoned"))?;
        if bytes.len() <= *cursor {
            return Ok(0);
        }
        let delta = &bytes[*cursor..];
        let delta_len = delta.len();
        self.serial.push_chunk(delta);
        *cursor = bytes.len();
        drop(cursor);
        Ok(delta_len)
    }

    /// Sever all Pod network traffic immediately by labeling `capsem.dev/quarantined=true`.
    ///
    /// Quarantine isolates the Pod's network without stopping the container; inspect
    /// [`KubernetesPodHandle::quarantine_reason`] to check quarantine status and call
    /// [`KubernetesPodHandle::stop_async`] or [`VmHandle::stop`] to terminate the Pod.
    pub async fn quarantine(&self, reason: impl Into<String>) -> Result<()> {
        let reason = reason.into();
        self.client
            .quarantine_pod(&self.bundle.namespace, &self.bundle.pod_name)
            .await?;
        if let Ok(mut guard) = self.quarantine_reason.lock() {
            *guard = Some(reason);
        }
        Ok(())
    }

    /// Async fail-closed teardown quarantining the Pod, deleting the allow NetworkPolicy,
    /// deleting the Pod, waiting for Pod disappearance (`404`), and finally removing the
    /// quarantine NetworkPolicy and ServiceAccount.
    pub async fn stop_async(&self) -> Result<()> {
        if let Ok(mut guard) = self.state.lock() {
            *guard = VmState::Stopping;
        }
        self.serial.flush();
        match self.client.delete_bundle(&self.bundle).await {
            Ok(()) => {
                if let Ok(mut guard) = self.state.lock() {
                    *guard = VmState::Stopped;
                }
                Ok(())
            }
            Err(err) => {
                if let Ok(mut guard) = self.state.lock() {
                    *guard = VmState::Error;
                }
                Err(err)
            }
        }
    }
}

impl VmHandle for KubernetesPodHandle {
    fn stop(&self) -> Result<()> {
        run_blocking(&self.io_runtime, self.stop_async())
    }

    fn state(&self) -> VmState {
        self.state.lock().map(|guard| *guard).unwrap_or(VmState::Unknown)
    }

    fn stop_reason(&self) -> Option<String> {
        self.stop_reason.lock().ok().and_then(|guard| guard.clone())
    }

    fn serial(&self) -> &dyn SerialConsole {
        self.serial.as_ref()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Drive a future synchronously on the backend's dedicated single-worker Tokio runtime
/// without panicking or deadlocking across `current_thread`, single-worker multi-thread,
/// multi-worker, or non-Tokio callers.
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
