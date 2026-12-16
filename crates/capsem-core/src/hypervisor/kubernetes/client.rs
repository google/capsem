//! Hardened Kubernetes REST API client built on `capsem-core`'s existing `reqwest` + `rustls` stack.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use capsem_foundation::poll::{poll_until, PollOpts};
use http::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::{StatusCode, Url};
use serde_json::{json, Value};

use super::config::{validate_api_url, KubernetesConfig};
use super::manifest::{PodManifestBundle, LABEL_QUARANTINED};
use super::status::{decode_created_meta, decode_pod_list, decode_pod_status, PodObservation};
use super::transport::{
    build_tls_config, drain_bounded_response, read_bounded_exact, read_bounded_sanitized_text, SafeKubeDnsResolver,
    TokenSource, MAX_ERROR_BODY_BYTES,
};

/// Maximum bytes accepted from a single one-shot Kubernetes Pod `/log` sync (1 MiB).
/// Streaming `follow=true` reads are bounded per line (`MAX_LOG_LINE_BYTES`) rather than total length.
pub(crate) const MAX_ONESHOT_LOG_BYTES: usize = 1024 * 1024;

/// Maximum bytes accepted from a Kubernetes `GET Pod` / `POST` status payload or watch line (256 KiB).
pub(crate) const MAX_POD_STATUS_BYTES: usize = 256 * 1024;

/// Default per-request HTTP timeout for non-streaming Kubernetes API calls.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Captured Kubernetes object UIDs and initial Pod `resourceVersion` returned by `POST`.
#[derive(Debug, Clone, Default)]
pub(crate) struct CreatedBundleUids {
    pub(crate) service_account_uid: Option<String>,
    pub(crate) quarantine_policy_uid: Option<String>,
    pub(crate) network_policy_uid: Option<String>,
    pub(crate) pod_uid: Option<String>,
    pub(crate) pod_resource_version: Option<String>,
}

/// Outcome of requesting a Kubernetes Pod `/log` stream or snapshot.
pub(crate) enum LogFetchOutcome {
    Ready(reqwest::Response),
    NotReady,
    NotFound,
}

/// Outcome of requesting a Kubernetes Pod `watch=true` stream.
pub(crate) enum WatchOpenOutcome {
    Stream(reqwest::Response),
    Unsupported,
    Gone,
}

enum PostError {
    Conflict(anyhow::Error),
    Rejected(anyhow::Error),
    Indeterminate(anyhow::Error),
}

impl PostError {
    fn into_error(self, context: &str) -> anyhow::Error {
        match self {
            Self::Conflict(err) | Self::Rejected(err) | Self::Indeterminate(err) => err.context(context.to_string()),
        }
    }
}

pub(super) enum PatchOutcome {
    Applied,
    NotFound,
    UidMismatch(String),
    Failed(anyhow::Error),
}

enum DeleteOutcome {
    Deleted,
    NotFound,
    UidMismatch(String),
    Failed(anyhow::Error),
}

/// Minimal Kubernetes API client scoped to Pod, ServiceAccount, and NetworkPolicy lifecycle.
#[derive(Clone)]
pub(crate) struct KubeApiClient {
    http: reqwest::Client,
    stream_http: reqwest::Client,
    base_url: String,
    auth: Arc<TokenSource>,
    has_auth: bool,
    pod_termination_wait: Duration,
}

impl fmt::Debug for KubeApiClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubeApiClient")
            .field("base_url", &self.base_url)
            .field("token", &self.has_auth.then_some("<redacted>"))
            .field("pod_termination_wait", &self.pod_termination_wait)
            .finish()
    }
}

impl KubeApiClient {
    /// Construct a TLS-verified Kubernetes API client from [`KubernetesConfig`].
    pub(crate) fn from_config(config: &KubernetesConfig) -> Result<Self> {
        config.validate()?;
        let parsed = validate_api_url(&config.api_server)?;
        let is_https = parsed.scheme() == "https";
        let tls_config = build_tls_config(is_https, config.ca_pem.as_deref(), config.allow_public_ca_roots)?;
        let resolver = Arc::new(SafeKubeDnsResolver);

        let http = reqwest::Client::builder()
            .no_proxy()
            .https_only(is_https)
            .use_preconfigured_tls(tls_config.clone())
            .dns_resolver(Arc::clone(&resolver))
            .connect_timeout(Duration::from_secs(10))
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("failed to build Kubernetes HTTP client")?;

        let stream_http = reqwest::Client::builder()
            .no_proxy()
            .https_only(is_https)
            .use_preconfigured_tls(tls_config)
            .dns_resolver(resolver)
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("failed to build Kubernetes streaming HTTP client")?;

        let has_auth = config.service_account_token.is_some() || config.token_path.is_some();
        let auth = Arc::new(TokenSource::new(
            config.service_account_token.clone(),
            config.token_path.clone(),
        )?);
        let wait_secs = config.termination_grace_period_secs.saturating_add(15).min(60);
        Ok(Self {
            http,
            stream_http,
            base_url: parsed.as_str().trim_end_matches('/').to_string(),
            auth,
            has_auth,
            pod_termination_wait: Duration::from_secs(wait_secs),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_termination_wait(mut self, wait: Duration) -> Self {
        self.pod_termination_wait = wait;
        self
    }

    async fn send_authed<F>(
        &self,
        client: &reqwest::Client,
        build: F,
    ) -> std::result::Result<reqwest::Response, reqwest::Error>
    where
        F: Fn(&reqwest::Client) -> reqwest::RequestBuilder,
    {
        let mut req = build(client);
        let used_gen = if let Some((header, generation)) = self.auth.current_header().await {
            req = req.header(AUTHORIZATION, header);
            Some(generation)
        } else {
            None
        };
        let resp = req.send().await?;
        if resp.status() == StatusCode::UNAUTHORIZED && self.auth.reload_on_unauthorized(used_gen).await {
            drain_bounded_response(resp).await;
            let mut retry = build(client);
            if let Some((header, _)) = self.auth.current_header().await {
                retry = retry.header(AUTHORIZATION, header);
            }
            return retry.send().await;
        }
        Ok(resp)
    }

    /// Create the per-session ServiceAccount, unconditional deny NetworkPolicy, allow
    /// NetworkPolicy, and Pod, returning their captured UIDs.
    ///
    /// Fails closed on `409 Conflict` and rolls back ONLY resources created by this call.
    /// If the final `POST Pod` fails with an indeterminate outcome (timeout, transport error,
    /// `429`, or `5xx`), the Pod may have been persisted by the API server; rollback
    /// quarantines and deletes the Pod and waits for `404` before removing the deny policy
    /// and ServiceAccount, retaining the deny policy fail-closed if absence is not proven.
    pub(crate) async fn create_bundle(&self, bundle: &PodManifestBundle) -> Result<CreatedBundleUids> {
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

        let mut uids = CreatedBundleUids::default();
        let mut created: Vec<(&'static str, String, Option<String>)> = Vec::with_capacity(3);

        let aux_steps: [(&'static str, &str, &str, &Value, u8); 3] = [
            (
                "sandbox ServiceAccount",
                &sa_create_url,
                &sa_delete_url,
                &bundle.service_account,
                0,
            ),
            (
                "sandbox quarantine NetworkPolicy",
                &netpol_create_url,
                &qtn_delete_url,
                &bundle.quarantine_policy,
                1,
            ),
            (
                "sandbox allow NetworkPolicy",
                &netpol_create_url,
                &net_delete_url,
                &bundle.network_policy,
                2,
            ),
        ];

        for (label, create_url, delete_url, body, slot) in aux_steps {
            match self.post_resource(create_url, body).await {
                Ok((uid, _rv)) => {
                    match slot {
                        0 => uids.service_account_uid.clone_from(&uid),
                        1 => uids.quarantine_policy_uid.clone_from(&uid),
                        2 => uids.network_policy_uid.clone_from(&uid),
                        _ => {}
                    }
                    created.push((label, delete_url.to_string(), uid));
                }
                Err(post_err) => {
                    // For step 1/2 (quarantine/allow NetworkPolicy), step 0 already proved we
                    // freshly created the unique ServiceAccount (409 on conflict), so an
                    // indeterminate 5xx/timeout can be safely swept without touching another session.
                    if slot >= 1 && matches!(post_err, PostError::Indeterminate(_)) {
                        created.push((label, delete_url.to_string(), None));
                    }
                    self.rollback_created(created).await;
                    return Err(post_err.into_error(&format!("creating {label}")));
                }
            }
        }

        match self.post_resource(&pod_create_url, &bundle.pod).await {
            Ok((pod_uid, pod_rv)) => {
                uids.pod_uid = pod_uid;
                uids.pod_resource_version = pod_rv;
                if let Some(ref pod_uid) = uids.pod_uid {
                    self.attach_owner_references(
                        bundle,
                        pod_uid,
                        [
                            (
                                "sandbox ServiceAccount",
                                &sa_delete_url,
                                uids.service_account_uid.as_deref(),
                            ),
                            (
                                "sandbox quarantine NetworkPolicy",
                                &qtn_delete_url,
                                uids.quarantine_policy_uid.as_deref(),
                            ),
                            (
                                "sandbox allow NetworkPolicy",
                                &net_delete_url,
                                uids.network_policy_uid.as_deref(),
                            ),
                        ],
                    )
                    .await;
                }
                Ok(uids)
            }
            Err(post_err) => {
                let indeterminate = matches!(post_err, PostError::Indeterminate(_));
                if indeterminate {
                    self.rollback_after_indeterminate_pod_create(bundle, &pod_delete_url, &uids)
                        .await;
                } else {
                    self.rollback_created(created).await;
                }
                Err(post_err.into_error("creating sandbox Pod"))
            }
        }
    }

    async fn rollback_created(&self, created: Vec<(&'static str, String, Option<String>)>) {
        for (rb_label, rb_url, uid) in created.into_iter().rev() {
            match self.delete_resource(&rb_url, uid.as_deref()).await {
                DeleteOutcome::Deleted | DeleteOutcome::NotFound => {}
                DeleteOutcome::UidMismatch(msg) => {
                    tracing::warn!(resource = rb_label, detail = %msg, "skipping rollback of replaced sandbox resource");
                }
                DeleteOutcome::Failed(rb_err) => {
                    tracing::warn!(resource = rb_label, error = %rb_err, "failed to roll back sandbox resource");
                }
            }
        }
    }

    async fn rollback_after_indeterminate_pod_create(
        &self,
        bundle: &PodManifestBundle,
        pod_delete_url: &str,
        uids: &CreatedBundleUids,
    ) {
        let ns = &bundle.namespace;
        let netpol_base = format!(
            "{}/apis/networking.k8s.io/v1/namespaces/{ns}/networkpolicies",
            self.base_url
        );
        let net_url = format!("{netpol_base}/{}", bundle.network_policy_name);
        let qtn_url = format!("{netpol_base}/{}", bundle.quarantine_policy_name);
        let sa_url = format!(
            "{}/api/v1/namespaces/{ns}/serviceaccounts/{}",
            self.base_url, bundle.service_account_name
        );

        let _ = self.patch_quarantine_inner(ns, &bundle.pod_name, None, true).await;
        // `quarantine_policy` matches `LABEL_SESSION` unconditionally, so removing the allow
        // policy immediately closes egress even if the quarantine label PATCH failed.
        let _ = self.delete_resource(&net_url, uids.network_policy_uid.as_deref()).await;

        let pod_absent = match self.delete_resource(pod_delete_url, None).await {
            DeleteOutcome::NotFound => {
                // An indeterminate POST Pod (e.g. client timeout or 502/504 from an upstream
                // proxy) may still be in flight and land after this 404. Retain the
                // unconditional deny policy and ServiceAccount fail-closed rather than
                // risking a late-landing Pod without its per-session deny policy.
                tracing::warn!(
                    pod = %bundle.pod_name,
                    "DELETE Pod returned 404 after indeterminate create; retaining quarantine NetworkPolicy and ServiceAccount fail-closed in case POST Pod lands late"
                );
                false
            }
            DeleteOutcome::Deleted => match self.wait_for_pod_absent(ns, &bundle.pod_name, None).await {
                Ok(absent) => absent,
                Err(err) => {
                    tracing::warn!(pod = %bundle.pod_name, error = %err, "failed to confirm Pod absence after indeterminate create; retaining quarantine NetworkPolicy");
                    false
                }
            },
            DeleteOutcome::UidMismatch(msg) => {
                tracing::warn!(pod = %bundle.pod_name, detail = %msg, "UID mismatch during indeterminate create rollback; retaining quarantine NetworkPolicy");
                false
            }
            DeleteOutcome::Failed(err) => {
                tracing::warn!(pod = %bundle.pod_name, error = %err, "failed to delete potentially persisted Pod after indeterminate create; retaining quarantine NetworkPolicy");
                false
            }
        };

        if pod_absent {
            let _ = self
                .delete_resource(&qtn_url, uids.quarantine_policy_uid.as_deref())
                .await;
            let _ = self.delete_resource(&sa_url, uids.service_account_uid.as_deref()).await;
        } else {
            tracing::warn!(
                pod = %bundle.pod_name,
                policy = %bundle.quarantine_policy_name,
                "retained quarantine NetworkPolicy fail-closed after indeterminate Pod create"
            );
        }
    }

    async fn attach_owner_references(
        &self,
        bundle: &PodManifestBundle,
        pod_uid: &str,
        targets: [(&'static str, &String, Option<&str>); 3],
    ) {
        let owner_ref = json!({
            "apiVersion": "v1",
            "kind": "Pod",
            "name": bundle.pod_name,
            "uid": pod_uid,
            "controller": true,
            "blockOwnerDeletion": false
        });
        for (label, url, target_uid) in targets {
            let mut metadata = json!({ "ownerReferences": [owner_ref.clone()] });
            if let Some(uid) = target_uid {
                metadata["uid"] = json!(uid);
            }
            let patch = json!({ "metadata": metadata });
            match self
                .send_authed(&self.http, |c| {
                    c.patch(url.as_str())
                        .header(CONTENT_TYPE, "application/merge-patch+json")
                        .json(&patch)
                })
                .await
            {
                Ok(resp) if resp.status().is_success() => {
                    drain_bounded_response(resp).await;
                }
                Ok(resp) => {
                    let status = resp.status();
                    let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
                    tracing::warn!(resource = label, %status, detail = %snippet, "failed to attach Pod ownerReference");
                }
                Err(err) => {
                    tracing::warn!(resource = label, error = %err, "failed to attach Pod ownerReference");
                }
            }
        }
    }

    /// Query the Pod's current status and classify it into a [`PodObservation`].
    pub(crate) async fn get_pod_status(&self, namespace: &str, pod_name: &str) -> Result<PodObservation> {
        let url = format!("{}/api/v1/namespaces/{namespace}/pods/{pod_name}", self.base_url);
        let resp = self
            .send_authed(&self.http, |c| c.get(&url))
            .await
            .context("GET Pod failed")?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            drain_bounded_response(resp).await;
            return Ok(PodObservation::not_found());
        }
        if !status.is_success() {
            let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
            bail!("Kubernetes GET Pod returned HTTP {status}: {snippet}");
        }
        let raw = read_bounded_exact(resp, MAX_POD_STATUS_BYTES)
            .await
            .context("reading Pod status response")?;
        decode_pod_status(&raw)
    }

    /// Perform a name-filtered `LIST` returning the collection `resourceVersion` (needed to
    /// resume a watch after HTTP `410 Gone` or a watch `ERROR` event) and the Pod if present.
    pub(crate) async fn list_pod_for_watch(
        &self,
        namespace: &str,
        pod_name: &str,
    ) -> Result<(String, Option<PodObservation>)> {
        let mut url = Url::parse(&format!("{}/api/v1/namespaces/{namespace}/pods", self.base_url))
            .context("constructing Kubernetes Pod list URL")?;
        url.query_pairs_mut()
            .append_pair("fieldSelector", &format!("metadata.name={pod_name}"));
        let url_str = url.as_str();
        let resp = self
            .send_authed(&self.http, |c| c.get(url_str))
            .await
            .context("LIST Pod failed")?;
        let status = resp.status();
        if !status.is_success() {
            let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
            bail!("Kubernetes LIST Pod returned HTTP {status}: {snippet}");
        }
        let raw = read_bounded_exact(resp, MAX_POD_STATUS_BYTES)
            .await
            .context("reading PodList response")?;
        decode_pod_list(&raw)
    }

    /// Open a streaming `watch=true` request scoped to `pod_name`.
    pub(crate) async fn open_pod_watch(
        &self,
        namespace: &str,
        pod_name: &str,
        resource_version: Option<&str>,
    ) -> Result<WatchOpenOutcome> {
        let mut url = Url::parse(&format!("{}/api/v1/namespaces/{namespace}/pods", self.base_url))
            .context("constructing Kubernetes Pod watch URL")?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("watch", "true");
            pairs.append_pair("fieldSelector", &format!("metadata.name={pod_name}"));
            pairs.append_pair("timeoutSeconds", "300");
            if let Some(rv) = resource_version.filter(|rv| !rv.is_empty()) {
                pairs.append_pair("resourceVersion", rv);
            }
        }
        let url_str = url.as_str();
        let resp = self
            .send_authed(&self.stream_http, |c| c.get(url_str))
            .await
            .context("GET Pod watch failed")?;
        let status = resp.status();
        if matches!(status, StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED) {
            drain_bounded_response(resp).await;
            return Ok(WatchOpenOutcome::Unsupported);
        }
        if status == StatusCode::GONE {
            drain_bounded_response(resp).await;
            return Ok(WatchOpenOutcome::Gone);
        }
        if !status.is_success() {
            let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
            bail!("Kubernetes Pod watch returned HTTP {status}: {snippet}");
        }
        Ok(WatchOpenOutcome::Stream(resp))
    }

    /// Open a streaming (`follow=true&timestamps=true`) Pod `/log` request without the 30s
    /// total request timeout.
    pub(crate) async fn fetch_pod_logs_stream(
        &self,
        namespace: &str,
        pod_name: &str,
        since_time: Option<&str>,
    ) -> Result<LogFetchOutcome> {
        let mut url = format!(
            "{}/api/v1/namespaces/{namespace}/pods/{pod_name}/log?container=sandbox&follow=true&timestamps=true",
            self.base_url
        );
        if let Some(ts) = since_time {
            url.push_str("&sinceTime=");
            url.push_str(ts);
        }
        self.fetch_logs_url(&self.stream_http, &url).await
    }

    /// Perform a single-shot incremental (`timestamps=true&limitBytes=1MiB`) Pod `/log` request.
    pub(crate) async fn fetch_pod_logs_once(
        &self,
        namespace: &str,
        pod_name: &str,
        since_time: Option<&str>,
    ) -> Result<LogFetchOutcome> {
        let mut url = format!(
            "{}/api/v1/namespaces/{namespace}/pods/{pod_name}/log?container=sandbox&timestamps=true&limitBytes={MAX_ONESHOT_LOG_BYTES}",
            self.base_url
        );
        if let Some(ts) = since_time {
            url.push_str("&sinceTime=");
            url.push_str(ts);
        }
        self.fetch_logs_url(&self.http, &url).await
    }

    async fn fetch_logs_url(&self, client: &reqwest::Client, url: &str) -> Result<LogFetchOutcome> {
        let resp = self
            .send_authed(client, |c| c.get(url))
            .await
            .context("GET Pod logs failed")?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            drain_bounded_response(resp).await;
            return Ok(LogFetchOutcome::NotFound);
        }
        if status == StatusCode::BAD_REQUEST {
            let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
            if snippet.contains("ContainerCreating")
                || snippet.contains("PodInitializing")
                || snippet.contains("waiting to start")
            {
                return Ok(LogFetchOutcome::NotReady);
            }
            bail!("Kubernetes GET Pod logs returned HTTP 400: {snippet}");
        }
        if !status.is_success() {
            let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
            bail!("Kubernetes GET Pod logs returned HTTP {status}: {snippet}");
        }
        Ok(LogFetchOutcome::Ready(resp))
    }

    /// Flip `capsem.dev/quarantined` to `"true"` via merge patch (with optional UID check).
    pub(crate) async fn quarantine_pod(&self, namespace: &str, pod_name: &str, uid: Option<&str>) -> Result<()> {
        match self.patch_quarantine_inner(namespace, pod_name, uid, false).await {
            PatchOutcome::Applied | PatchOutcome::NotFound => Ok(()),
            PatchOutcome::UidMismatch(msg) => bail!("Kubernetes PATCH Pod quarantine UID mismatch: {msg}"),
            PatchOutcome::Failed(err) => Err(err),
        }
    }

    pub(super) async fn patch_quarantine_inner(
        &self,
        namespace: &str,
        pod_name: &str,
        uid: Option<&str>,
        ignore_not_found: bool,
    ) -> PatchOutcome {
        let url = format!("{}/api/v1/namespaces/{namespace}/pods/{pod_name}", self.base_url);
        let mut metadata = json!({
            "labels": {
                LABEL_QUARANTINED: "true"
            }
        });
        if let Some(u) = uid {
            metadata["uid"] = json!(u);
        }
        let patch = json!({ "metadata": metadata });
        let resp = match self
            .send_authed(&self.http, |c| {
                c.patch(&url)
                    .header(CONTENT_TYPE, "application/merge-patch+json")
                    .json(&patch)
            })
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                return PatchOutcome::Failed(anyhow::Error::new(err).context("PATCH Pod quarantine label failed"))
            }
        };
        let status = resp.status();
        if status.is_success() {
            drain_bounded_response(resp).await;
            return PatchOutcome::Applied;
        }
        if ignore_not_found && status == StatusCode::NOT_FOUND {
            drain_bounded_response(resp).await;
            return PatchOutcome::NotFound;
        }
        let text = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
        if uid.is_some()
            && matches!(status, StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY)
            && is_uid_mismatch_text(&text)
        {
            return PatchOutcome::UidMismatch(text);
        }
        PatchOutcome::Failed(anyhow::anyhow!(
            "Kubernetes PATCH Pod quarantine returned HTTP {status}: {text}"
        ))
    }

    /// Delete the sandbox bundle fail-closed with UID preconditions when captured:
    ///
    /// 1. Quarantine the Pod (ignoring `404`) and delete the allow `NetworkPolicy` first
    ///    while keeping the unconditional per-session deny `NetworkPolicy` active. Because the
    ///    deny policy matches `LABEL_SESSION` regardless of `LABEL_QUARANTINED`, removing the
    ///    allow policy immediately remains fail-closed even when the quarantine `PATCH` fails
    ///    (on `UidMismatch`, abort before touching the allow policy or Pod).
    /// 2. Delete the Pod with `preconditions.uid` (when captured). On UID mismatch, abort
    ///    without deleting a replacement Pod.
    /// 3. Poll `GET Pod` until `404` (or a different UID) confirms the Pod is gone, using
    ///    `capsem_foundation::poll::poll_until` bounded by a hard `tokio::time::timeout_at`.
    /// 4. Only after absence is confirmed, delete the unconditional deny `NetworkPolicy` and
    ///    `ServiceAccount` (each guarded by its captured UID).
    pub(crate) async fn delete_bundle(&self, bundle: &PodManifestBundle, uids: &CreatedBundleUids) -> Result<()> {
        self.delete_bundle_inner(bundle, uids, false).await
    }

    pub(super) async fn delete_bundle_after_quarantine(
        &self,
        bundle: &PodManifestBundle,
        uids: &CreatedBundleUids,
    ) -> Result<()> {
        self.delete_bundle_inner(bundle, uids, true).await
    }

    async fn delete_bundle_inner(
        &self,
        bundle: &PodManifestBundle,
        uids: &CreatedBundleUids,
        already_quarantined: bool,
    ) -> Result<()> {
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

        if !already_quarantined {
            match self
                .patch_quarantine_inner(ns, &bundle.pod_name, uids.pod_uid.as_deref(), true)
                .await
            {
                PatchOutcome::Applied | PatchOutcome::NotFound => {}
                PatchOutcome::UidMismatch(msg) => {
                    bail!(
                        "refusing to tear down replaced sandbox Pod '{}': {msg}",
                        bundle.pod_name
                    );
                }
                PatchOutcome::Failed(err) => {
                    tracing::warn!(
                        pod = %bundle.pod_name,
                        error = %err,
                        "failed to quarantine Pod prior to deletion; removing allow NetworkPolicy while keeping unconditional deny policy active"
                    );
                }
            }
        }
        record_delete_outcome(
            &mut errors,
            "sandbox allow NetworkPolicy",
            self.delete_resource(&netpol_url, uids.network_policy_uid.as_deref())
                .await,
        );

        let pod_absent_check = match self.delete_resource(&pod_url, uids.pod_uid.as_deref()).await {
            DeleteOutcome::NotFound => Some(true),
            DeleteOutcome::Deleted => None,
            DeleteOutcome::UidMismatch(msg) => {
                errors.push(format!("deleting sandbox Pod skipped due to UID mismatch: {msg}"));
                Some(false)
            }
            DeleteOutcome::Failed(err) => {
                errors.push(format!("deleting sandbox Pod: {err}"));
                Some(false)
            }
        };

        let pod_absent = match pod_absent_check {
            Some(known) => known,
            None => match self
                .wait_for_pod_absent(ns, &bundle.pod_name, uids.pod_uid.as_deref())
                .await
            {
                Ok(true) => true,
                Ok(false) => {
                    errors.push(format!(
                        "sandbox Pod '{}' did not terminate within {:?}; retained quarantine NetworkPolicy fail-closed",
                        bundle.pod_name, self.pod_termination_wait
                    ));
                    false
                }
                Err(err) => {
                    errors.push(format!(
                        "verifying sandbox Pod termination (retained quarantine NetworkPolicy fail-closed): {err}"
                    ));
                    false
                }
            },
        };

        if pod_absent {
            record_delete_outcome(
                &mut errors,
                "sandbox quarantine NetworkPolicy",
                self.delete_resource(&qtn_url, uids.quarantine_policy_uid.as_deref())
                    .await,
            );
            record_delete_outcome(
                &mut errors,
                "sandbox ServiceAccount",
                self.delete_resource(&sa_url, uids.service_account_uid.as_deref()).await,
            );
        }

        if !errors.is_empty() {
            bail!("failed to delete sandbox bundle: {}", errors.join("; "));
        }
        Ok(())
    }

    async fn wait_for_pod_absent(&self, namespace: &str, pod_name: &str, expected_uid: Option<&str>) -> Result<bool> {
        let url = format!("{}/api/v1/namespaces/{namespace}/pods/{pod_name}", self.base_url);
        let deadline = tokio::time::Instant::now() + self.pod_termination_wait;
        let opts = PollOpts::new("k8s-pod-absent", self.pod_termination_wait);
        let outcome = tokio::time::timeout_at(
            deadline,
            poll_until(opts, || async {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Some(Ok(false));
                }
                let resp = match self.send_authed(&self.http, |c| c.get(&url).timeout(remaining)).await {
                    Ok(resp) => resp,
                    Err(err) => {
                        tracing::debug!(pod = %pod_name, error = %err, "transient GET Pod error during teardown; retrying");
                        return None;
                    }
                };
                let status = resp.status();
                if status == StatusCode::NOT_FOUND {
                    drain_bounded_response(resp).await;
                    return Some(Ok(true));
                }
                if status.is_success() {
                    if let Some(expected) = expected_uid {
                        if let Ok(raw) = read_bounded_exact(resp, MAX_POD_STATUS_BYTES).await {
                            if let Ok((Some(observed_uid), _)) = decode_created_meta(&raw) {
                                if observed_uid != expected {
                                    return Some(Ok(true));
                                }
                            }
                        }
                    } else {
                        drain_bounded_response(resp).await;
                    }
                    return None;
                }
                let snippet = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
                if status == StatusCode::REQUEST_TIMEOUT
                    || status == StatusCode::TOO_MANY_REQUESTS
                    || status.is_server_error()
                {
                    tracing::debug!(pod = %pod_name, %status, "retryable HTTP status during teardown wait");
                    return None;
                }
                Some(Err(anyhow::anyhow!(
                    "Kubernetes GET Pod during teardown returned HTTP {status}: {snippet}"
                )))
            }),
        )
        .await;

        match outcome {
            Ok(Ok(res)) => res,
            Ok(Err(_)) | Err(_) => Ok(false),
        }
    }

    async fn post_resource(
        &self,
        url: &str,
        body: &Value,
    ) -> std::result::Result<(Option<String>, Option<String>), PostError> {
        let resp = self
            .send_authed(&self.http, |c| c.post(url).json(body))
            .await
            .map_err(|err| PostError::Indeterminate(anyhow::Error::new(err).context(format!("POST {url} failed"))))?;
        let status = resp.status();
        if status.is_success() {
            let raw = read_bounded_exact(resp, MAX_POD_STATUS_BYTES).await.map_err(|err| {
                PostError::Indeterminate(err.context(format!("POST {url} response could not be read within bounds")))
            })?;
            let (uid, rv) = decode_created_meta(&raw).map_err(|err| {
                PostError::Indeterminate(err.context(format!("POST {url} returned undecodable metadata")))
            })?;
            if uid.is_none() {
                return Err(PostError::Indeterminate(anyhow::anyhow!(
                    "POST {url} succeeded (HTTP {status}) without metadata.uid"
                )));
            }
            return Ok((uid, rv));
        }
        let text = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
        let err = anyhow::anyhow!("Kubernetes POST {url} returned HTTP {status}: {text}");
        if status == StatusCode::CONFLICT {
            Err(PostError::Conflict(err))
        } else if status.is_server_error()
            || status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::REQUEST_TIMEOUT
        {
            Err(PostError::Indeterminate(err))
        } else {
            Err(PostError::Rejected(err))
        }
    }

    async fn delete_resource(&self, url: &str, uid: Option<&str>) -> DeleteOutcome {
        let delete_opts = uid.map(|u| {
            json!({
                "apiVersion": "v1",
                "kind": "DeleteOptions",
                "preconditions": { "uid": u }
            })
        });
        let resp = match self
            .send_authed(&self.http, |c| {
                let req = c.delete(url);
                match &delete_opts {
                    Some(opts) => req.json(opts),
                    None => req,
                }
            })
            .await
        {
            Ok(resp) => resp,
            Err(err) => return DeleteOutcome::Failed(anyhow::Error::new(err).context(format!("DELETE {url} failed"))),
        };
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            drain_bounded_response(resp).await;
            return DeleteOutcome::NotFound;
        }
        if status.is_success() {
            drain_bounded_response(resp).await;
            return DeleteOutcome::Deleted;
        }
        let text = read_bounded_sanitized_text(resp, MAX_ERROR_BODY_BYTES).await;
        if uid.is_some()
            && (status == StatusCode::PRECONDITION_FAILED
                || (status == StatusCode::CONFLICT && is_uid_mismatch_text(&text)))
        {
            return DeleteOutcome::UidMismatch(text);
        }
        DeleteOutcome::Failed(anyhow::anyhow!(
            "Kubernetes DELETE {url} returned HTTP {status}: {text}"
        ))
    }
}

pub(super) fn is_uid_mismatch_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("metadata.uid")
        || lower.contains("uid in the precondition")
        || lower.contains("uid in precondition")
        || lower.contains("uid precondition")
        || lower.contains("uid mismatch")
}

fn record_delete_outcome(errors: &mut Vec<String>, label: &str, outcome: DeleteOutcome) {
    match outcome {
        DeleteOutcome::Deleted | DeleteOutcome::NotFound => {}
        DeleteOutcome::UidMismatch(msg) => {
            errors.push(format!("deleting {label} skipped due to UID mismatch: {msg}"));
        }
        DeleteOutcome::Failed(err) => {
            errors.push(format!("deleting {label}: {err}"));
        }
    }
}
