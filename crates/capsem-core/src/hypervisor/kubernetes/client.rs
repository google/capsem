//! Lightweight Kubernetes REST API client built on `capsem-core`'s existing `reqwest` + `rustls` stack.

use std::fmt;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use capsem_crypto::secrets::Zeroizing;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::vm::VmState;

use super::config::{validate_api_url, KubernetesConfig};
use super::manifest::{PodManifestBundle, LABEL_QUARANTINED};

/// Maximum bytes accepted from a single Kubernetes Pod `/log` snapshot (1 MiB).
const MAX_POD_LOG_BYTES: usize = 1024 * 1024;

/// Maximum bytes accepted from a Kubernetes `GET Pod` status payload (256 KiB).
const MAX_POD_STATUS_BYTES: usize = 256 * 1024;

/// Maximum bytes read from an error or keep-alive drain response body (16 KiB).
const MAX_ERROR_BODY_BYTES: usize = 16 * 1024;

/// Initial poll interval while waiting for a deleted Pod to terminate before removing quarantine policies.
const POD_TERMINATION_POLL_INITIAL: Duration = Duration::from_millis(50);

/// Maximum poll interval during Pod termination backoff.
const POD_TERMINATION_POLL_MAX: Duration = Duration::from_millis(500);

/// Terminal container waiting reasons mapped directly onto [`VmState::Error`].
const TERMINAL_WAITING_REASONS: &[&str] = &[
    "ImagePullBackOff",
    "ErrImagePull",
    "CreateContainerConfigError",
    "CreateContainerError",
    "CrashLoopBackOff",
    "InvalidImageName",
    "RunContainerError",
];

#[derive(Deserialize)]
struct PodStatusResponse {
    #[serde(default)]
    metadata: PodMetadataSummary,
    #[serde(default)]
    status: PodStatusSummary,
}

#[derive(Default, Deserialize)]
struct PodMetadataSummary {
    #[serde(rename = "deletionTimestamp")]
    deletion_timestamp: Option<String>,
}

#[derive(Default, Deserialize)]
struct PodStatusSummary {
    phase: Option<String>,
    reason: Option<String>,
    #[serde(default, rename = "containerStatuses")]
    container_statuses: Vec<ContainerStatusSummary>,
}

#[derive(Default, Deserialize)]
struct ContainerStatusSummary {
    state: Option<ContainerStateSummary>,
}

#[derive(Default, Deserialize)]
struct ContainerStateSummary {
    waiting: Option<ContainerWaitingSummary>,
}

#[derive(Default, Deserialize)]
struct ContainerWaitingSummary {
    reason: Option<String>,
}

/// Minimal Kubernetes API client scoped to Pod, ServiceAccount, and NetworkPolicy lifecycle.
#[derive(Clone)]
pub(crate) struct KubeApiClient {
    http: reqwest::Client,
    base_url: String,
    token: Option<Zeroizing<String>>,
    pod_termination_wait: Duration,
}

impl fmt::Debug for KubeApiClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubeApiClient")
            .field("base_url", &self.base_url)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("pod_termination_wait", &self.pod_termination_wait)
            .finish()
    }
}

impl KubeApiClient {
    /// Construct a TLS-verified Kubernetes API client from [`KubernetesConfig`].
    pub(crate) fn from_config(config: &KubernetesConfig) -> Result<Self> {
        config.validate()?;
        let parsed = validate_api_url(&config.api_server)?;
        let _ = capsem_crypto::tls::provider().install_default();

        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            .https_only(parsed.scheme() == "https")
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none());

        if let Some(ca_pem) = &config.ca_pem {
            let certs = reqwest::Certificate::from_pem_bundle(ca_pem)
                .context("failed to parse Kubernetes cluster CA PEM bundle")?;
            ensure!(
                !certs.is_empty(),
                "Kubernetes cluster CA PEM bundle contained no certificates"
            );
            builder = builder.tls_built_in_root_certs(false);
            for cert in certs {
                builder = builder.add_root_certificate(cert);
            }
        }

        let http = builder.build().context("failed to build Kubernetes HTTP client")?;
        let wait_secs = config.termination_grace_period_secs.saturating_add(5).min(35);
        Ok(Self {
            http,
            base_url: parsed.as_str().trim_end_matches('/').to_string(),
            token: config.service_account_token.clone(),
            pod_termination_wait: Duration::from_secs(wait_secs),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_termination_wait(mut self, wait: Duration) -> Self {
        self.pod_termination_wait = wait;
        self
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(token) => req.bearer_auth(token.as_str()),
            None => req,
        }
    }

    /// Create the per-session ServiceAccount, quarantine and allow NetworkPolicies, and Pod.
    ///
    /// Fails closed on `409 Conflict` and rolls back ONLY resources created by this call in
    /// reverse order, ensuring a duplicate or colliding session cannot destroy an existing
    /// live session's Pod or NetworkPolicies.
    pub(crate) async fn create_bundle(&self, bundle: &PodManifestBundle) -> Result<()> {
        let ns = &bundle.namespace;
        let sa_create_url = format!("{}/api/v1/namespaces/{ns}/serviceaccounts", self.base_url);
        let sa_delete_url = format!("{sa_create_url}/{}", bundle.service_account_name);

        let netpol_create_url = format!(
            "{}/apis/networking.k8s.io/v1/namespaces/{ns}/networkpolicies",
            self.base_url
        );
        let qtn_delete_url = format!("{netpol_create_url}/{}", bundle.quarantine_policy_name);
        let net_delete_url = format!("{netpol_create_url}/{}", bundle.network_policy_name);

        let pod_create_url = format!("{}/api/v1/namespaces/{ns}/pods", self.base_url);
        let pod_delete_url = format!("{pod_create_url}/{}", bundle.pod_name);

        let steps: [(&'static str, &str, &str, &Value); 4] = [
            (
                "sandbox ServiceAccount",
                &sa_create_url,
                &sa_delete_url,
                &bundle.service_account,
            ),
            (
                "sandbox quarantine NetworkPolicy",
                &netpol_create_url,
                &qtn_delete_url,
                &bundle.quarantine_policy,
            ),
            (
                "sandbox default-deny NetworkPolicy",
                &netpol_create_url,
                &net_delete_url,
                &bundle.network_policy,
            ),
            ("sandbox Pod", &pod_create_url, &pod_delete_url, &bundle.pod),
        ];

        let mut created: Vec<(&'static str, String)> = Vec::with_capacity(steps.len());
        for (label, create_url, delete_url, body) in steps {
            if let Err(err) = self
                .post_resource(create_url, body)
                .await
                .with_context(|| format!("creating {label}"))
            {
                for (rb_label, rb_url) in created.into_iter().rev() {
                    if let Err(rb_err) = self.delete_resource(&rb_url).await {
                        tracing::warn!(resource = rb_label, error = %rb_err, "failed to roll back sandbox resource");
                    }
                }
                return Err(err);
            }
            created.push((label, delete_url.to_string()));
        }
        Ok(())
    }

    /// Query the Pod's current status and map it onto [`VmState`] plus an optional diagnostic reason.
    pub(crate) async fn get_pod_status(&self, namespace: &str, pod_name: &str) -> Result<(VmState, Option<String>)> {
        let url = format!("{}/api/v1/namespaces/{namespace}/pods/{pod_name}", self.base_url);
        let resp = self
            .apply_auth(self.http.get(&url))
            .send()
            .await
            .context("GET Pod failed")?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            drain_bounded_response(resp).await;
            return Ok((VmState::Stopped, None));
        }
        if !status.is_success() {
            let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
            bail!("Kubernetes GET Pod returned HTTP {status}: {snippet}");
        }
        let raw = read_bounded_bytes(resp, MAX_POD_STATUS_BYTES)
            .await
            .context("reading bounded Pod status response")?;
        let body: PodStatusResponse = serde_json::from_slice(&raw).context("decoding Pod status JSON")?;

        if body.metadata.deletion_timestamp.is_some() {
            return Ok((VmState::Stopping, None));
        }
        for cs in &body.status.container_statuses {
            if let Some(reason) = cs
                .state
                .as_ref()
                .and_then(|s| s.waiting.as_ref())
                .and_then(|w| w.reason.as_deref())
            {
                if TERMINAL_WAITING_REASONS.contains(&reason) {
                    return Ok((VmState::Error, Some(format!("container waiting: {reason}"))));
                }
            }
        }
        let phase = body.status.phase.as_deref().unwrap_or("Unknown");
        let vm_state = pod_phase_to_vm_state(phase);
        let reason = if vm_state == VmState::Error {
            Some(
                body.status
                    .reason
                    .unwrap_or_else(|| "pod entered Failed phase".to_string()),
            )
        } else {
            None
        };
        Ok((vm_state, reason))
    }

    /// Fetch a bounded snapshot of the sandbox container's stdout/stderr log bytes (capped at 1 MiB).
    pub(crate) async fn fetch_pod_logs(&self, namespace: &str, pod_name: &str) -> Result<Vec<u8>> {
        let url = format!(
            "{}/api/v1/namespaces/{namespace}/pods/{pod_name}/log?container=sandbox&limitBytes={MAX_POD_LOG_BYTES}",
            self.base_url
        );
        let resp = self
            .apply_auth(self.http.get(&url))
            .send()
            .await
            .context("GET Pod logs failed")?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            drain_bounded_response(resp).await;
            return Ok(Vec::new());
        }
        if status == StatusCode::BAD_REQUEST {
            let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
            if snippet.contains("ContainerCreating")
                || snippet.contains("PodInitializing")
                || snippet.contains("waiting to start")
            {
                return Ok(Vec::new());
            }
            bail!("Kubernetes GET Pod logs returned HTTP 400: {snippet}");
        }
        if !status.is_success() {
            let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
            bail!("Kubernetes GET Pod logs returned HTTP {status}: {snippet}");
        }
        read_bounded_bytes(resp, MAX_POD_LOG_BYTES).await
    }

    /// Flip `capsem.dev/quarantined` to `"true"` via merge patch, triggering the quarantine NetworkPolicy.
    pub(crate) async fn quarantine_pod(&self, namespace: &str, pod_name: &str) -> Result<()> {
        self.patch_quarantine(namespace, pod_name, false).await
    }

    async fn patch_quarantine(&self, namespace: &str, pod_name: &str, ignore_not_found: bool) -> Result<()> {
        let url = format!("{}/api/v1/namespaces/{namespace}/pods/{pod_name}", self.base_url);
        let patch = json!({
            "metadata": {
                "labels": {
                    LABEL_QUARANTINED: "true"
                }
            }
        });
        let resp = self
            .apply_auth(
                self.http
                    .patch(&url)
                    .header("content-type", "application/merge-patch+json")
                    .json(&patch),
            )
            .send()
            .await
            .context("PATCH Pod quarantine label failed")?;
        let status = resp.status();
        if status.is_success() || (ignore_not_found && status == StatusCode::NOT_FOUND) {
            drain_bounded_response(resp).await;
            return Ok(());
        }
        let text = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
        bail!("Kubernetes PATCH Pod quarantine returned HTTP {status}: {text}");
    }

    /// Delete the sandbox bundle fail-closed with zero unrestricted-egress teardown window:
    ///
    /// 1. Quarantine the Pod (best-effort, ignoring `404`) and delete the allow `NetworkPolicy`
    ///    first while keeping the deny-all quarantine `NetworkPolicy` active.
    /// 2. Delete the Pod.
    /// 3. Poll `GET Pod` until `404` confirms the Pod has terminated.
    /// 4. Only after the Pod is gone, delete the quarantine `NetworkPolicy` and `ServiceAccount`.
    ///    If the Pod does not terminate within the bounded wait, the quarantine `NetworkPolicy`
    ///    is deliberately retained fail-closed and an error is returned.
    pub(crate) async fn delete_bundle(&self, bundle: &PodManifestBundle) -> Result<()> {
        let ns = &bundle.namespace;
        let pod_url = format!("{}/api/v1/namespaces/{ns}/pods/{}", self.base_url, bundle.pod_name);
        let netpol_url = format!(
            "{}/apis/networking.k8s.io/v1/namespaces/{ns}/networkpolicies/{}",
            self.base_url, bundle.network_policy_name
        );
        let qtn_url = format!(
            "{}/apis/networking.k8s.io/v1/namespaces/{ns}/networkpolicies/{}",
            self.base_url, bundle.quarantine_policy_name
        );
        let sa_url = format!(
            "{}/api/v1/namespaces/{ns}/serviceaccounts/{}",
            self.base_url, bundle.service_account_name
        );

        let mut errors = Vec::new();

        // Step 1: Sever egress before terminating the Pod.
        // Only delete the allow NetworkPolicy early when quarantine succeeded; if PATCH
        // fails, retain `network_policy` until the Pod is confirmed gone (`404`) so the
        // Pod never drops to zero matching NetworkPolicies on clusters without a
        // namespace-wide baseline deny policy.
        let quarantined = match self.patch_quarantine(ns, &bundle.pod_name, true).await {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(
                    pod = %bundle.pod_name,
                    error = %err,
                    "failed to quarantine Pod prior to deletion; deferring allow NetworkPolicy removal until Pod 404"
                );
                false
            }
        };
        if quarantined {
            if let Err(err) = self.delete_resource(&netpol_url).await {
                errors.push(format!("deleting sandbox NetworkPolicy: {err}"));
            }
        }

        // Step 2: Request Pod deletion. If DELETE fails, retain active NetworkPolicies
        // fail-closed immediately rather than polling a Pod that was never marked for deletion.
        let pod_delete_ok = match self.delete_resource(&pod_url).await {
            Ok(()) => true,
            Err(err) => {
                errors.push(format!("deleting sandbox Pod: {err}"));
                false
            }
        };

        // Step 3: Wait until GET Pod returns 404 before lifting remaining NetworkPolicies and SA.
        if pod_delete_ok {
            match self.wait_for_pod_absent(ns, &bundle.pod_name).await {
                Ok(true) => {
                    if !quarantined {
                        if let Err(err) = self.delete_resource(&netpol_url).await {
                            errors.push(format!("deleting deferred sandbox NetworkPolicy: {err}"));
                        }
                    }
                    if let Err(err) = self.delete_resource(&qtn_url).await {
                        errors.push(format!("deleting sandbox quarantine NetworkPolicy: {err}"));
                    }
                    if let Err(err) = self.delete_resource(&sa_url).await {
                        errors.push(format!("deleting sandbox ServiceAccount: {err}"));
                    }
                }
                Ok(false) => {
                    errors.push(format!(
                        "sandbox Pod '{}' did not terminate within {:?}; retained quarantine NetworkPolicy fail-closed",
                        bundle.pod_name, self.pod_termination_wait
                    ));
                }
                Err(err) => {
                    errors.push(format!(
                        "verifying sandbox Pod termination (retained quarantine NetworkPolicy fail-closed): {err}"
                    ));
                }
            }
        }

        if !errors.is_empty() {
            bail!("failed to delete sandbox bundle: {}", errors.join("; "));
        }
        Ok(())
    }

    async fn wait_for_pod_absent(&self, namespace: &str, pod_name: &str) -> Result<bool> {
        let url = format!("{}/api/v1/namespaces/{namespace}/pods/{pod_name}", self.base_url);
        let deadline = Instant::now() + self.pod_termination_wait;
        let mut backoff = POD_TERMINATION_POLL_INITIAL;
        loop {
            let resp = self
                .apply_auth(self.http.get(&url))
                .send()
                .await
                .context("polling GET Pod during teardown")?;
            let status = resp.status();
            if status == StatusCode::NOT_FOUND {
                drain_bounded_response(resp).await;
                return Ok(true);
            }
            if !status.is_success() {
                let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
                bail!("Kubernetes GET Pod during teardown returned HTTP {status}: {snippet}");
            }
            drain_bounded_response(resp).await;
            let now = Instant::now();
            if now >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(backoff.min(deadline.saturating_duration_since(now))).await;
            backoff = (backoff * 2).min(POD_TERMINATION_POLL_MAX);
        }
    }

    async fn post_resource(&self, url: &str, body: &Value) -> Result<()> {
        let resp = self
            .apply_auth(self.http.post(url).json(body))
            .send()
            .await
            .with_context(|| format!("POST {url} failed"))?;
        let status = resp.status();
        if status.is_success() {
            drain_bounded_response(resp).await;
            return Ok(());
        }
        let text = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
        bail!("Kubernetes POST {url} returned HTTP {status}: {text}");
    }

    async fn delete_resource(&self, url: &str) -> Result<()> {
        let resp = self
            .apply_auth(self.http.delete(url))
            .send()
            .await
            .with_context(|| format!("DELETE {url} failed"))?;
        let status = resp.status();
        if status.is_success() || status == StatusCode::NOT_FOUND {
            drain_bounded_response(resp).await;
            return Ok(());
        }
        let text = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
        bail!("Kubernetes DELETE {url} returned HTTP {status}: {text}");
    }
}

async fn read_bounded_bytes(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while out.len() < max_bytes {
        let Some(chunk) = resp.chunk().await.context("reading Kubernetes HTTP response chunk")? else {
            break;
        };
        let remaining = max_bytes - out.len();
        let take = chunk.len().min(remaining);
        out.extend_from_slice(&chunk[..take]);
    }
    Ok(out)
}

async fn drain_bounded_response(resp: reqwest::Response) {
    let _ = read_bounded_bytes(resp, MAX_ERROR_BODY_BYTES).await;
}

async fn read_bounded_sanitized_text(resp: reqwest::Response, max_bytes: usize) -> String {
    match read_bounded_bytes(resp, max_bytes).await {
        Ok(bytes) => sanitize_error_snippet(&bytes),
        Err(_) => String::new(),
    }
}

fn sanitize_error_snippet(raw: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(lossy.len());
    for ch in lossy.chars() {
        if ch.is_control() {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

/// Map a Kubernetes Pod `status.phase` string onto Capsem's unified [`VmState`].
pub fn pod_phase_to_vm_state(phase: &str) -> VmState {
    match phase {
        "Pending" => VmState::Booting,
        "Running" => VmState::Running,
        "Succeeded" => VmState::Stopped,
        "Failed" => VmState::Error,
        _ => VmState::Unknown,
    }
}
