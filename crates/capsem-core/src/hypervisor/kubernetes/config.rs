//! Configuration for the experimental Kubernetes sandbox backend.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use capsem_crypto::secrets::{constant_time_eq, Zeroizing};
use serde::{Deserialize, Serialize};

use crate::vm::config::{MAX_CPU, MAX_RAM, MIN_RAM};

pub use super::validation::{
    parse_k8s_quantity_bytes, validate_api_url, validate_digest_pinned_image, validate_dns_label,
    validate_dns_subdomain, validate_gateway_url, validate_k8s_label_key, validate_k8s_label_value,
    validate_session_id,
};
use super::validation::{validate_command, validate_service_host, validate_toleration, FORBIDDEN_SANDBOX_NAMESPACES};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

/// Default namespace for Capsem Kubernetes sandbox Pods.
pub const DEFAULT_NAMESPACE: &str = "capsem-sandboxes";

/// Default gateway namespace permitted by the sandbox allow `NetworkPolicy`.
pub const DEFAULT_GATEWAY_NAMESPACE: &str = "capsem-system";

/// Default execution deadline once a sandbox Pod starts (`spec.activeDeadlineSeconds`, 1 hour).
///
/// Note: Kubernetes does not auto-delete completed or failed bare Pods on deadline expiry;
/// callers must still invoke `stop_async()` / `stop()` (and `ownerReferences` handle
/// garbage collection of auxiliary session objects once the Pod is deleted).
pub const DEFAULT_ACTIVE_DEADLINE_SECS: u64 = 3600;

/// Default bounded Pod termination grace period in seconds (1..=30; 0 is forbidden).
pub const DEFAULT_TERMINATION_GRACE_PERIOD_SECS: u64 = 5;

/// Default `/workspace` `emptyDir` size limit.
pub const DEFAULT_WORKSPACE_SIZE_LIMIT: &str = "2Gi";

/// Default `/tmp` memory-backed `emptyDir` size limit.
///
/// Sized at `128Mi` so even the minimum `256Mi` sandbox retains `128Mi` of application RAM.
pub const DEFAULT_TMP_SIZE_LIMIT: &str = "128Mi";

/// Default container `ephemeral-storage` limit.
pub const DEFAULT_EPHEMERAL_STORAGE_LIMIT: &str = "4Gi";

/// Non-root UID/GID enforced inside sandbox containers.
pub const SANDBOX_NON_ROOT_UID: u64 = 65532;

/// Minimum application RAM reserved outside memory-backed `/tmp` (128 MiB).
pub const MIN_APP_RAM_RESERVE_MIB: u64 = 128;

/// Minimum sandbox memory allocation (shared with `VmConfig`, 256 MiB).
pub const MIN_SANDBOX_RAM_MIB: u64 = MIN_RAM / MIB;

/// Maximum sandbox memory allocation (shared with `VmConfig` and reference `LimitRange`, 16 GiB).
pub const MAX_SANDBOX_RAM_MIB: u64 = MAX_RAM / MIB;

/// Maximum sandbox vCPU count (shared with `VmConfig` and reference `LimitRange`).
pub const MAX_SANDBOX_CPU_COUNT: u32 = MAX_CPU;

/// Maximum container `ephemeral-storage` limit matching the reference `LimitRange` (16 GiB).
pub const MAX_EPHEMERAL_STORAGE_BYTES: u64 = 16 * GIB;

/// Maximum accepted service-account bearer token size (64 KiB).
pub(crate) const MAX_SA_TOKEN_BYTES: u64 = 64 * 1024;

/// Maximum accepted cluster CA PEM bundle size (1 MiB).
const MAX_CA_BUNDLE_BYTES: u64 = MIB;

/// Maximum accepted in-cluster namespace file size (256 bytes).
const MAX_NAMESPACE_FILE_BYTES: u64 = 256;

const MIN_VOLUME_LIMIT_BYTES: u64 = MIB;
const MAX_TMP_LIMIT_BYTES: u64 = 16 * GIB;
const MIN_EPHEMERAL_STORAGE_BYTES: u64 = 256 * MIB;

/// Unsandboxed OCI runtimes rejected even from explicit `allowed_runtime_classes`.
const DISALLOWED_UNSANDBOXED_RUNTIMES: &[&str] = &["runc", "crun", "youki"];

/// Kubernetes container isolation runtime backing a sandbox Pod.
///
/// `GVisor` (`runsc`, configured with `systrap` on the node) isolates container
/// syscalls in a user-space kernel without requiring `/dev/kvm`. `Kata` (`kata-clh`)
/// runs a Cloud Hypervisor micro-VM per Pod on bare metal or nested virtualization.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KubernetesRuntime {
    /// gVisor (`runsc`, `systrap` platform on nodes) — zero `/dev/kvm` requirement.
    #[default]
    #[serde(rename = "gvisor")]
    GVisor,
    /// Kata Containers (`kata-clh`) — hardware-virtualized micro-VM per Pod.
    Kata,
    /// Operator-supplied Kubernetes `RuntimeClass` name (must appear in `allowed_runtime_classes`).
    Custom(String),
}

impl KubernetesRuntime {
    /// Return the Kubernetes `spec.runtimeClassName` value.
    pub fn runtime_class_name(&self) -> &str {
        match self {
            Self::GVisor => "gvisor",
            Self::Kata => "kata-clh",
            Self::Custom(name) => name.as_str(),
        }
    }
}

/// A Kubernetes Pod scheduling toleration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodToleration {
    pub key: String,
    pub operator: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub effect: String,
}

/// Configuration for running Capsem sandboxes as hardened Kubernetes Pods.
#[derive(Clone, Eq)]
pub struct KubernetesConfig {
    /// Kubernetes API server base URL (for example, `https://kubernetes.default.svc`).
    pub api_server: String,
    /// Target namespace where sandbox Pods and per-session resources are created.
    pub namespace: String,
    /// Namespace hosting the Capsem egress proxy and MCP gateway services.
    pub gateway_namespace: String,
    /// Pod label selector matching Capsem gateway Pods in `gateway_namespace`.
    ///
    /// Defaults to `app.kubernetes.io/part-of=capsem` and `app.kubernetes.io/component=gateway`.
    pub gateway_pod_selector: BTreeMap<String, String>,
    /// Container sandbox RuntimeClass (`gvisor`, `kata-clh`, or an allowlisted custom class).
    pub runtime: KubernetesRuntime,
    /// Explicit allowlist of permitted `RuntimeClass` names.
    ///
    /// Defaults to `["gvisor", "kata-clh"]`. Unsandboxed runtimes (`runc`, `crun`, `youki`)
    /// are rejected unconditionally.
    pub allowed_runtime_classes: Vec<String>,
    /// Digest-pinned OCI image reference (`<repo>[:tag]@sha256:<64 hex>`).
    pub sandbox_image: String,
    /// Optional Bearer token for Kubernetes API authentication (zeroized on drop, redacted in `Debug`).
    pub service_account_token: Option<Zeroizing<String>>,
    /// Optional path to a rotating projected ServiceAccount token file.
    ///
    /// Populated by `from_in_cluster_env` and cleared by `set_service_account_token`.
    /// When set, `KubeApiClient` reloads the token periodically and on `401 Unauthorized`.
    pub token_path: Option<PathBuf>,
    /// Optional PEM-encoded cluster CA certificate bundle.
    pub ca_pem: Option<Vec<u8>>,
    /// Explicitly allow trusting public WebPKI root CAs when `ca_pem` is `None` for `https://`.
    ///
    /// Defaults to `false` so bearer tokens are never sent to servers signed by arbitrary
    /// public CAs unless an operator opts in (e.g. a cluster API behind a public-CA proxy).
    pub allow_public_ca_roots: bool,
    /// Optional Capsem egress proxy `https://` URL injected into the sandbox environment.
    pub egress_proxy_url: Option<String>,
    /// Optional post-DNAT container `targetPort` for `egress_proxy_url` in the `NetworkPolicy`.
    ///
    /// Kubernetes `NetworkPolicy` is evaluated after Service DNAT; set this when the
    /// Service port (e.g. `443`) differs from the gateway Pod's listening port (e.g. `8443`).
    pub egress_proxy_target_port: Option<u16>,
    /// Optional Capsem MCP gateway `https://` URL injected into the sandbox environment.
    pub mcp_gateway_url: Option<String>,
    /// Optional post-DNAT container `targetPort` for `mcp_gateway_url` in the `NetworkPolicy`.
    pub mcp_gateway_target_port: Option<u16>,
    /// Whether the per-session `NetworkPolicy` allows UDP/TCP 53 and 5353 (non-root CoreDNS
    /// `targetPort`) egress to `kube-system` Pods matching `k8s-app=kube-dns`.
    ///
    /// Defaults to `false` to prevent DNS-tunneling exfiltration when gateways are addressed
    /// by numeric IP literal.
    pub allow_cluster_dns: bool,
    /// Emit `spec.hostUsers: false` (Kubernetes Pod user namespaces) for extra defense in depth.
    ///
    /// Defaults to `false` because older containerd/`runsc` shims reject `hostUsers: false`
    /// unless CRI user-namespace support is enabled on all sandbox nodes.
    pub isolate_user_namespace: bool,
    /// Execution deadline once the Pod starts (`spec.activeDeadlineSeconds`, 30..=86400).
    pub active_deadline_secs: u64,
    /// Bounded Pod termination grace period (`spec.terminationGracePeriodSeconds`, 1..=30).
    ///
    /// `0` is forbidden because it lets the API server remove the Pod object before kubelet
    /// confirms container termination.
    pub termination_grace_period_secs: u64,
    /// Size cap for the ephemeral `/workspace` `emptyDir` volume (must be `<= ephemeral_storage_limit`).
    pub workspace_size_limit: String,
    /// Size cap for the memory-backed `/tmp` `emptyDir` volume.
    pub tmp_size_limit: String,
    /// Container `ephemeral-storage` resource limit (`256Mi..=16Gi`, matching reference `LimitRange`).
    pub ephemeral_storage_limit: String,
    /// Container `imagePullPolicy` (`Always`, `IfNotPresent`, or `Never`).
    pub image_pull_policy: String,
    /// Optional Kubernetes `nodeSelector` constraints for a dedicated sandbox node pool.
    pub node_selector: BTreeMap<String, String>,
    /// Optional tolerations matching sandbox node pool taints (empty-key wildcards rejected).
    pub tolerations: Vec<PodToleration>,
    /// Additional operator labels attached to created sandbox resources.
    pub extra_labels: BTreeMap<String, String>,
    /// Optional command override for the sandbox container entrypoint.
    pub command: Vec<String>,
    /// Controller's own namespace recorded by `from_in_cluster_env` when present so
    /// subsequent `validate()` calls reject moving sandboxes into the controller namespace.
    pub(crate) controller_namespace: Option<String>,
}

impl PartialEq for KubernetesConfig {
    fn eq(&self, other: &Self) -> bool {
        let token_eq = match (&self.service_account_token, &other.service_account_token) {
            (Some(a), Some(b)) => constant_time_eq(a.as_bytes(), b.as_bytes()),
            (None, None) => true,
            _ => false,
        };
        token_eq
            && self.api_server == other.api_server
            && self.namespace == other.namespace
            && self.gateway_namespace == other.gateway_namespace
            && self.gateway_pod_selector == other.gateway_pod_selector
            && self.runtime == other.runtime
            && self.allowed_runtime_classes == other.allowed_runtime_classes
            && self.sandbox_image == other.sandbox_image
            && self.token_path == other.token_path
            && self.ca_pem == other.ca_pem
            && self.allow_public_ca_roots == other.allow_public_ca_roots
            && self.egress_proxy_url == other.egress_proxy_url
            && self.egress_proxy_target_port == other.egress_proxy_target_port
            && self.mcp_gateway_url == other.mcp_gateway_url
            && self.mcp_gateway_target_port == other.mcp_gateway_target_port
            && self.allow_cluster_dns == other.allow_cluster_dns
            && self.isolate_user_namespace == other.isolate_user_namespace
            && self.active_deadline_secs == other.active_deadline_secs
            && self.termination_grace_period_secs == other.termination_grace_period_secs
            && self.workspace_size_limit == other.workspace_size_limit
            && self.tmp_size_limit == other.tmp_size_limit
            && self.ephemeral_storage_limit == other.ephemeral_storage_limit
            && self.image_pull_policy == other.image_pull_policy
            && self.node_selector == other.node_selector
            && self.tolerations == other.tolerations
            && self.extra_labels == other.extra_labels
            && self.command == other.command
            && self.controller_namespace == other.controller_namespace
    }
}

impl fmt::Debug for KubernetesConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubernetesConfig")
            .field("api_server", &self.api_server)
            .field("namespace", &self.namespace)
            .field("gateway_namespace", &self.gateway_namespace)
            .field("gateway_pod_selector", &self.gateway_pod_selector)
            .field("runtime", &self.runtime)
            .field("allowed_runtime_classes", &self.allowed_runtime_classes)
            .field("sandbox_image", &self.sandbox_image)
            .field(
                "service_account_token",
                &self.service_account_token.as_ref().map(|_| "<redacted>"),
            )
            .field("token_path", &self.token_path)
            .field("ca_pem_bytes", &self.ca_pem.as_ref().map(Vec::len))
            .field("allow_public_ca_roots", &self.allow_public_ca_roots)
            .field("egress_proxy_url", &self.egress_proxy_url)
            .field("egress_proxy_target_port", &self.egress_proxy_target_port)
            .field("mcp_gateway_url", &self.mcp_gateway_url)
            .field("mcp_gateway_target_port", &self.mcp_gateway_target_port)
            .field("allow_cluster_dns", &self.allow_cluster_dns)
            .field("isolate_user_namespace", &self.isolate_user_namespace)
            .field("active_deadline_secs", &self.active_deadline_secs)
            .field("termination_grace_period_secs", &self.termination_grace_period_secs)
            .field("workspace_size_limit", &self.workspace_size_limit)
            .field("tmp_size_limit", &self.tmp_size_limit)
            .field("ephemeral_storage_limit", &self.ephemeral_storage_limit)
            .field("image_pull_policy", &self.image_pull_policy)
            .field("node_selector", &self.node_selector)
            .field("tolerations", &self.tolerations)
            .field("extra_labels", &self.extra_labels)
            .field("command", &self.command)
            .finish()
    }
}

impl KubernetesConfig {
    /// Create a hardened default configuration targeting `api_server` and a digest-pinned image.
    pub fn new(api_server: impl Into<String>, sandbox_image: impl Into<String>) -> Self {
        Self {
            api_server: api_server.into(),
            namespace: DEFAULT_NAMESPACE.to_string(),
            gateway_namespace: DEFAULT_GATEWAY_NAMESPACE.to_string(),
            gateway_pod_selector: BTreeMap::from([
                ("app.kubernetes.io/part-of".to_string(), "capsem".to_string()),
                ("app.kubernetes.io/component".to_string(), "gateway".to_string()),
            ]),
            runtime: KubernetesRuntime::GVisor,
            allowed_runtime_classes: vec!["gvisor".to_string(), "kata-clh".to_string()],
            sandbox_image: sandbox_image.into(),
            service_account_token: None,
            token_path: None,
            ca_pem: None,
            allow_public_ca_roots: false,
            egress_proxy_url: None,
            egress_proxy_target_port: None,
            mcp_gateway_url: None,
            mcp_gateway_target_port: None,
            allow_cluster_dns: false,
            isolate_user_namespace: false,
            active_deadline_secs: DEFAULT_ACTIVE_DEADLINE_SECS,
            termination_grace_period_secs: DEFAULT_TERMINATION_GRACE_PERIOD_SECS,
            workspace_size_limit: DEFAULT_WORKSPACE_SIZE_LIMIT.to_string(),
            tmp_size_limit: DEFAULT_TMP_SIZE_LIMIT.to_string(),
            ephemeral_storage_limit: DEFAULT_EPHEMERAL_STORAGE_LIMIT.to_string(),
            image_pull_policy: "IfNotPresent".to_string(),
            node_selector: BTreeMap::new(),
            tolerations: Vec::new(),
            extra_labels: BTreeMap::new(),
            command: Vec::new(),
            controller_namespace: None,
        }
    }

    /// Set a static Kubernetes API bearer token (stored inside a zeroizing wrapper) and
    /// clear any previously configured rotating `token_path`.
    pub fn set_service_account_token(&mut self, token: impl Into<String>) {
        self.service_account_token = Some(Zeroizing::new(token.into()));
        self.token_path = None;
    }

    /// Build configuration from standard in-cluster Kubernetes service-account files
    /// (`/var/run/secrets/kubernetes.io/serviceaccount`) and `KUBERNETES_SERVICE_{HOST,PORT}`.
    ///
    /// Sandbox Pods default to [`DEFAULT_NAMESPACE`] (`capsem-sandboxes`) unless
    /// `CAPSEM_K8S_NAMESPACE` is explicitly set. If `sa_dir/namespace` is present,
    /// the configured sandbox namespace must differ from the controller's own namespace.
    /// `CAPSEM_K8S_RUNTIME_CLASS` accepts only `gvisor`, `kata`, or `kata-clh`.
    pub fn from_in_cluster_env(sandbox_image: impl Into<String>) -> Result<Self> {
        const SA_DIR: &str = "/var/run/secrets/kubernetes.io/serviceaccount";
        Self::from_service_account_dir_with_env(Path::new(SA_DIR), sandbox_image, |key| std::env::var(key).ok())
    }

    /// Build configuration from an explicit service-account mount directory and env lookup.
    pub(crate) fn from_service_account_dir_with_env<F>(
        sa_dir: &Path,
        sandbox_image: impl Into<String>,
        env: F,
    ) -> Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let non_empty = |key: &str| env(key).map(|raw| raw.trim().to_string()).filter(|v| !v.is_empty());

        let host = non_empty("KUBERNETES_SERVICE_HOST").context("KUBERNETES_SERVICE_HOST is not set")?;
        validate_service_host(&host)?;

        let port = non_empty("KUBERNETES_SERVICE_PORT").unwrap_or_else(|| "443".to_string());
        ensure!(
            port.parse::<u16>().is_ok_and(|p| p > 0),
            "KUBERNETES_SERVICE_PORT must be a valid TCP port: {port:?}"
        );
        let api_server = if host.parse::<Ipv6Addr>().is_ok() {
            format!("https://[{host}]:{port}")
        } else {
            format!("https://{host}:{port}")
        };

        let token_path = sa_dir.join("token");
        let token = read_bounded_zeroizing_string(&token_path, MAX_SA_TOKEN_BYTES, "in-cluster service account token")?;
        ensure!(!token.is_empty(), "in-cluster service account token is empty");

        let ca_pem = read_bounded_file(&sa_dir.join("ca.crt"), MAX_CA_BUNDLE_BYTES, "in-cluster CA bundle")?;
        ensure!(!ca_pem.is_empty(), "in-cluster CA bundle is empty");

        let namespace = non_empty("CAPSEM_K8S_NAMESPACE").unwrap_or_else(|| DEFAULT_NAMESPACE.to_string());
        let ns_file = sa_dir.join("namespace");
        let mut controller_namespace = None;
        match read_bounded_zeroizing_string(&ns_file, MAX_NAMESPACE_FILE_BYTES, "in-cluster namespace") {
            Ok(controller_ns) if !controller_ns.is_empty() => {
                ensure!(
                    namespace != controller_ns.as_str(),
                    "sandbox namespace ({namespace:?}) must differ from the controller's own namespace"
                );
                controller_namespace = Some(controller_ns.to_string());
            }
            Ok(_) => {}
            Err(err)
                if err
                    .root_cause()
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) => {}
            Err(err) => return Err(err),
        }

        let mut cfg = Self::new(api_server, sandbox_image);
        cfg.namespace = namespace;
        cfg.controller_namespace = controller_namespace;
        if let Some(gw_ns) = non_empty("CAPSEM_K8S_GATEWAY_NAMESPACE") {
            cfg.gateway_namespace = gw_ns;
        }
        cfg.service_account_token = Some(token);
        cfg.token_path = Some(token_path);
        cfg.ca_pem = Some(ca_pem);
        cfg.egress_proxy_url = non_empty("CAPSEM_K8S_EGRESS_PROXY");
        cfg.mcp_gateway_url = non_empty("CAPSEM_K8S_MCP_GATEWAY");
        if let Some(dns_flag) = non_empty("CAPSEM_K8S_ALLOW_CLUSTER_DNS") {
            cfg.allow_cluster_dns = match dns_flag.to_ascii_lowercase().as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                other => bail!("CAPSEM_K8S_ALLOW_CLUSTER_DNS must be true/false/1/0, got {other:?}"),
            };
        }
        if let Some(rt) = non_empty("CAPSEM_K8S_RUNTIME_CLASS") {
            cfg.runtime = match rt.as_str() {
                "gvisor" => KubernetesRuntime::GVisor,
                "kata" | "kata-clh" => KubernetesRuntime::Kata,
                other => bail!("CAPSEM_K8S_RUNTIME_CLASS must be one of gvisor, kata, or kata-clh, got {other:?}"),
            };
        }
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validate all security-critical configuration invariants fail-closed.
    pub fn validate(&self) -> Result<()> {
        let parsed_api = validate_api_url(&self.api_server)?;
        if let Some(ca_pem) = &self.ca_pem {
            ensure!(
                parsed_api.scheme() == "https",
                "ca_pem cannot be configured with plaintext http:// api_server"
            );
            ensure!(!ca_pem.is_empty(), "ca_pem must not be empty when set");
            ensure!(
                (ca_pem.len() as u64) <= MAX_CA_BUNDLE_BYTES,
                "ca_pem exceeds maximum size of {MAX_CA_BUNDLE_BYTES} bytes"
            );
        }
        if let Some(token) = &self.service_account_token {
            validate_bearer_token(token)?;
        }
        if let Some(path) = &self.token_path {
            ensure!(!path.as_os_str().is_empty(), "token_path must not be empty when set");
        }

        validate_dns_label(&self.namespace, "namespace")?;
        ensure!(
            !FORBIDDEN_SANDBOX_NAMESPACES.contains(&self.namespace.as_str()),
            "sandbox namespace must not be a reserved Kubernetes system namespace: {:?}",
            self.namespace
        );
        ensure!(
            Some(self.namespace.as_str()) != self.controller_namespace.as_deref(),
            "sandbox namespace ({:?}) must differ from the controller's own namespace",
            self.namespace
        );
        validate_dns_label(&self.gateway_namespace, "gateway_namespace")?;
        ensure!(
            self.namespace != self.gateway_namespace,
            "sandbox namespace and gateway_namespace must be distinct to isolate sandbox Pods from gateways"
        );
        ensure!(
            !self.gateway_pod_selector.is_empty(),
            "gateway_pod_selector must not be empty"
        );
        for (k, v) in &self.gateway_pod_selector {
            validate_k8s_label_key(k, "gateway_pod_selector")?;
            validate_k8s_label_value(v, "gateway_pod_selector")?;
        }

        ensure!(
            !self.allowed_runtime_classes.is_empty(),
            "allowed_runtime_classes must not be empty"
        );
        for allowed in &self.allowed_runtime_classes {
            validate_dns_subdomain(allowed, "allowed_runtime_classes")?;
            ensure!(
                !DISALLOWED_UNSANDBOXED_RUNTIMES.contains(&allowed.as_str()),
                "allowed_runtime_classes must not include unsandboxed runtime {allowed:?}"
            );
        }
        let runtime_name = self.runtime.runtime_class_name();
        validate_dns_subdomain(runtime_name, "runtime_class_name")?;
        ensure!(
            self.allowed_runtime_classes
                .iter()
                .any(|allowed| allowed == runtime_name),
            "runtime_class_name {runtime_name:?} is not in allowed_runtime_classes"
        );

        validate_digest_pinned_image(&self.sandbox_image)?;
        ensure!(
            matches!(self.image_pull_policy.as_str(), "Always" | "IfNotPresent" | "Never"),
            "image_pull_policy must be Always, IfNotPresent, or Never: {:?}",
            self.image_pull_policy
        );
        ensure!(
            (30..=86_400).contains(&self.active_deadline_secs),
            "active_deadline_secs ({}) must be in [30, 86400]",
            self.active_deadline_secs
        );
        ensure!(
            (1..=30).contains(&self.termination_grace_period_secs),
            "termination_grace_period_secs ({}) must be in [1, 30]; 0 force-deletes the Pod before kubelet stops it",
            self.termination_grace_period_secs
        );

        let workspace_bytes = parse_k8s_quantity_bytes(&self.workspace_size_limit, "workspace_size_limit")?;
        ensure!(
            (MIN_VOLUME_LIMIT_BYTES..=MAX_EPHEMERAL_STORAGE_BYTES).contains(&workspace_bytes),
            "workspace_size_limit must be in [1Mi, 16Gi]: {:?}",
            self.workspace_size_limit
        );
        let tmp_bytes = parse_k8s_quantity_bytes(&self.tmp_size_limit, "tmp_size_limit")?;
        ensure!(
            (MIN_VOLUME_LIMIT_BYTES..=MAX_TMP_LIMIT_BYTES).contains(&tmp_bytes),
            "tmp_size_limit must be in [1Mi, 16Gi]: {:?}",
            self.tmp_size_limit
        );
        let eph_bytes = parse_k8s_quantity_bytes(&self.ephemeral_storage_limit, "ephemeral_storage_limit")?;
        ensure!(
            (MIN_EPHEMERAL_STORAGE_BYTES..=MAX_EPHEMERAL_STORAGE_BYTES).contains(&eph_bytes),
            "ephemeral_storage_limit must be in [256Mi, 16Gi] (matching reference LimitRange): {:?}",
            self.ephemeral_storage_limit
        );
        ensure!(
            workspace_bytes <= eph_bytes,
            "workspace_size_limit ({}) must not exceed ephemeral_storage_limit ({})",
            self.workspace_size_limit,
            self.ephemeral_storage_limit
        );

        for (k, v) in &self.extra_labels {
            validate_k8s_label_key(k, "extra_labels")?;
            validate_k8s_label_value(v, "extra_labels")?;
            ensure!(
                !k.starts_with("capsem.dev/")
                    && k != "app.kubernetes.io/managed-by"
                    && k != "app.kubernetes.io/component"
                    && k != "app.kubernetes.io/part-of",
                "extra_labels must not override reserved Capsem label key: {k:?}"
            );
        }
        for (k, v) in &self.node_selector {
            validate_k8s_label_key(k, "node_selector")?;
            validate_k8s_label_value(v, "node_selector")?;
        }
        for tol in &self.tolerations {
            validate_toleration(tol)?;
        }
        validate_command(&self.command)?;

        ensure!(
            self.egress_proxy_target_port != Some(0),
            "egress_proxy_target_port must not be 0"
        );
        ensure!(
            self.mcp_gateway_target_port != Some(0),
            "mcp_gateway_target_port must not be 0"
        );
        if let Some(proxy) = &self.egress_proxy_url {
            validate_gateway_url(proxy, "egress_proxy_url", self.allow_cluster_dns)?;
        }
        if let Some(mcp) = &self.mcp_gateway_url {
            validate_gateway_url(mcp, "mcp_gateway_url", self.allow_cluster_dns)?;
        }
        Ok(())
    }
}

pub(crate) fn validate_bearer_token(token: &str) -> Result<()> {
    ensure!(!token.is_empty(), "service_account_token must not be empty when set");
    ensure!(
        (token.len() as u64) <= MAX_SA_TOKEN_BYTES,
        "service_account_token exceeds maximum size of {MAX_SA_TOKEN_BYTES} bytes"
    );
    ensure!(
        token.bytes().all(|b| (0x21..=0x7e).contains(&b)),
        "service_account_token must contain only printable non-whitespace ASCII characters"
    );
    Ok(())
}

/// Convert an arbitrary `session_id` into a deterministic, collision-resistant RFC-1123 DNS label.
///
/// Always appends a 24-hex-char (96-bit) BLAKE3 suffix derived from the exact `session_id`
/// bytes so distinct session IDs (such as `"sess_1"` vs `"sess-1"` or shared prefixes
/// exceeding the 63-character Kubernetes label limit) are disambiguated deterministically.
/// Any residual collision fails closed with `409 Conflict` in the Kubernetes API server.
pub fn sanitize_pod_name(prefix: &str, session_id: &str) -> Result<String> {
    const HASH_BYTES: usize = 12;
    const HASH_HEX_LEN: usize = HASH_BYTES * 2;
    const MAX_PREFIX_LEN: usize = 63 - 1 - HASH_HEX_LEN;

    validate_dns_label(prefix, "prefix")?;
    ensure!(
        prefix.len() <= MAX_PREFIX_LEN,
        "prefix must be at most {MAX_PREFIX_LEN} characters to accommodate hash suffix: {prefix:?}"
    );

    let mut slug = String::with_capacity(session_id.len().min(63));
    for ch in session_id.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '-' | '_' | '.') && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= 63 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    ensure!(
        !trimmed.is_empty(),
        "session_id contains no RFC-1123 characters: {session_id:?}"
    );

    let digest = capsem_crypto::blake3::hash(session_id.as_bytes());
    let mut hash_hex = String::with_capacity(HASH_HEX_LEN);
    for byte in &digest.as_bytes()[..HASH_BYTES] {
        use std::fmt::Write as _;
        let _ = write!(&mut hash_hex, "{byte:02x}");
    }

    // Budget: `{prefix}-{slug}-{hash24}` <= 63 chars.
    let max_slug = 63usize.saturating_sub(prefix.len() + 1 + 1 + HASH_HEX_LEN);
    let truncated = trimmed[..trimmed.len().min(max_slug)].trim_end_matches('-');
    let candidate = if truncated.is_empty() {
        format!("{prefix}-{hash_hex}")
    } else {
        format!("{prefix}-{truncated}-{hash_hex}")
    };
    validate_dns_label(&candidate, "pod_name")?;
    Ok(candidate)
}

fn read_bounded_file(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>> {
    let mut raw = read_bounded_file_zeroizing(path, max_bytes, label)?;
    Ok(std::mem::take(&mut *raw))
}

fn read_bounded_file_zeroizing(path: &Path, max_bytes: u64, label: &str) -> Result<Zeroizing<Vec<u8>>> {
    let mut file = capsem_foundation::unix::fs::open_regular_file_nonblocking(path)
        .with_context(|| format!("failed to open {label}: {}", path.display()))?;
    let max_usize = usize::try_from(max_bytes).context("bounded file limit overflows usize")?;
    let cap = max_usize.checked_add(1).context("bounded file limit overflows usize")?;
    // Pre-allocate the exact buffer once so secret bytes are never copied across
    // Vec reallocations onto freed heap memory.
    let mut buf = Zeroizing::new(vec![0u8; cap]);
    let mut written = 0usize;
    while written < cap {
        match file.read(&mut buf[written..]) {
            Ok(0) => break,
            Ok(n) => written += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err).with_context(|| format!("failed to read {label}: {}", path.display())),
        }
    }
    ensure!(
        written <= max_usize,
        "{label} exceeds maximum allowed size of {max_bytes} bytes"
    );
    buf.truncate(written);
    Ok(buf)
}

pub(crate) fn read_bounded_zeroizing_string(path: &Path, max_bytes: u64, label: &str) -> Result<Zeroizing<String>> {
    let mut raw = read_bounded_file_zeroizing(path, max_bytes, label)?;
    let start = raw.iter().take_while(|b| b.is_ascii_whitespace()).count();
    let end = raw
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |idx| idx + 1);
    let new_len = end.saturating_sub(start);
    if start > 0 && new_len > 0 {
        raw.copy_within(start..end, 0);
    }
    raw[new_len..].fill(0);
    raw.truncate(new_len);
    std::str::from_utf8(&raw).with_context(|| format!("{label} is not valid UTF-8"))?;
    let owned = std::mem::take(&mut *raw);
    let s = String::from_utf8(owned).with_context(|| format!("{label} is not valid UTF-8"))?;
    Ok(Zeroizing::new(s))
}
