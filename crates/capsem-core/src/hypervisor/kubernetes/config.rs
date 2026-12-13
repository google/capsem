//! Configuration for the Kubernetes sandbox backend.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use anyhow::{bail, ensure, Context, Result};
use capsem_crypto::secrets::Zeroizing;
use reqwest::Url;
use serde::{Deserialize, Serialize};

/// Default namespace for Capsem Kubernetes sandbox Pods.
pub const DEFAULT_NAMESPACE: &str = "capsem-sandboxes";

/// Default gateway namespace permitted by the sandbox default-deny NetworkPolicy.
pub const DEFAULT_GATEWAY_NAMESPACE: &str = "capsem-system";

/// Default maximum sandbox Pod lifetime (1 hour).
pub const DEFAULT_ACTIVE_DEADLINE_SECS: u64 = 3600;

/// Default bounded Pod termination grace period (seconds) to minimize teardown windows.
pub const DEFAULT_TERMINATION_GRACE_PERIOD_SECS: u64 = 5;

/// Default `/workspace` emptyDir size limit.
pub const DEFAULT_WORKSPACE_SIZE_LIMIT: &str = "2Gi";

/// Default `/tmp` memory-backed emptyDir size limit.
pub const DEFAULT_TMP_SIZE_LIMIT: &str = "256Mi";

/// Default container ephemeral storage limit.
pub const DEFAULT_EPHEMERAL_STORAGE_LIMIT: &str = "4Gi";

/// Non-root UID/GID enforced inside sandbox containers.
pub const SANDBOX_NON_ROOT_UID: u64 = 65532;

/// Minimum sandbox memory allocation (256 MiB).
pub const MIN_SANDBOX_RAM_MIB: u64 = 256;

/// Maximum sandbox memory allocation matching `LimitRange` defaults (16 GiB).
pub const MAX_SANDBOX_RAM_MIB: u64 = 16 * 1024;

/// Maximum sandbox vCPU count matching `LimitRange` defaults.
pub const MAX_SANDBOX_CPU_COUNT: u32 = 8;

/// Maximum accepted service-account bearer token size (64 KiB).
const MAX_SA_TOKEN_BYTES: u64 = 64 * 1024;

/// Maximum accepted cluster CA PEM bundle size (1 MiB).
const MAX_CA_BUNDLE_BYTES: u64 = 1024 * 1024;

const MIN_VOLUME_LIMIT_BYTES: u64 = 1024 * 1024;
const MAX_TMP_LIMIT_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const MIN_EPHEMERAL_STORAGE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_STORAGE_LIMIT_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// Kubernetes container isolation runtime backing a sandbox Pod.
///
/// Unlike the local KVM backend, `GVisor` (`runsc` in `systrap` mode) provides
/// a user-space Linux kernel boundary without requiring `/dev/kvm`, nested
/// virtualization, or host CPU virtualization extensions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KubernetesRuntime {
    /// gVisor (`runsc`, `systrap` platform) — zero `/dev/kvm` or host CPU access required.
    #[default]
    #[serde(rename = "gvisor")]
    GVisor,
    /// Kata Containers (`kata-clh`) — hardware-virtualized micro-VM per Pod on bare metal.
    Kata,
    /// Operator-supplied Kubernetes `RuntimeClass` name.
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
#[derive(Clone, PartialEq, Eq)]
pub struct KubernetesConfig {
    /// Kubernetes API server base URL (for example, `https://kubernetes.default.svc`).
    pub api_server: String,
    /// Target namespace where sandbox Pods and per-session resources are created.
    pub namespace: String,
    /// Namespace hosting the Capsem egress proxy and MCP gateway services.
    pub gateway_namespace: String,
    /// Container sandbox RuntimeClass (`gvisor`, `kata-clh`, or custom).
    pub runtime: KubernetesRuntime,
    /// Digest-pinned OCI image reference (`<repo>@sha256:<64 hex>`).
    pub sandbox_image: String,
    /// Optional Bearer token for Kubernetes API authentication (zeroized on drop, redacted in `Debug`).
    pub service_account_token: Option<Zeroizing<String>>,
    /// Optional PEM-encoded cluster CA certificate bundle.
    pub ca_pem: Option<Vec<u8>>,
    /// Optional Capsem egress proxy URL injected into the sandbox environment.
    ///
    /// Its port (or scheme default) is automatically added to the per-session gateway
    /// `NetworkPolicy` egress allowlist.
    pub egress_proxy_url: Option<String>,
    /// Optional Capsem MCP gateway URL injected into the sandbox environment.
    ///
    /// Its port (or scheme default) is automatically added to the per-session gateway
    /// `NetworkPolicy` egress allowlist.
    pub mcp_gateway_url: Option<String>,
    /// Whether the per-session `NetworkPolicy` allows direct UDP/TCP 53 & 5353 egress to
    /// `kube-system/kube-dns`.
    ///
    /// Defaults to `false` to prevent DNS-tunneling exfiltration when the sandbox routes all
    /// traffic through an IP-addressed `egress_proxy_url` (where the proxy resolves DNS outside
    /// the sandbox). Enable only when cluster DNS resolution is needed for Service DNS names
    /// and paired with a filtering DNS policy.
    pub allow_cluster_dns: bool,
    /// Hard upper bound on Pod lifetime (`spec.activeDeadlineSeconds`).
    pub active_deadline_secs: u64,
    /// Bounded Pod termination grace period (`spec.terminationGracePeriodSeconds`, 0..=30).
    pub termination_grace_period_secs: u64,
    /// Size cap for the ephemeral `/workspace` `emptyDir` volume.
    pub workspace_size_limit: String,
    /// Size cap for the memory-backed `/tmp` `emptyDir` volume.
    pub tmp_size_limit: String,
    /// Container `ephemeral-storage` resource limit.
    pub ephemeral_storage_limit: String,
    /// Container `imagePullPolicy` (`Always`, `IfNotPresent`, or `Never`).
    pub image_pull_policy: String,
    /// Optional Kubernetes `nodeSelector` constraints for a dedicated sandbox node pool.
    pub node_selector: BTreeMap<String, String>,
    /// Optional tolerations matching sandbox node pool taints.
    pub tolerations: Vec<PodToleration>,
    /// Additional operator labels attached to created sandbox resources.
    pub extra_labels: BTreeMap<String, String>,
    /// Optional command override for the sandbox container entrypoint.
    pub command: Vec<String>,
}

impl fmt::Debug for KubernetesConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KubernetesConfig")
            .field("api_server", &self.api_server)
            .field("namespace", &self.namespace)
            .field("gateway_namespace", &self.gateway_namespace)
            .field("runtime", &self.runtime)
            .field("sandbox_image", &self.sandbox_image)
            .field(
                "service_account_token",
                &self.service_account_token.as_ref().map(|_| "<redacted>"),
            )
            .field("ca_pem_bytes", &self.ca_pem.as_ref().map(Vec::len))
            .field("egress_proxy_url", &self.egress_proxy_url)
            .field("mcp_gateway_url", &self.mcp_gateway_url)
            .field("allow_cluster_dns", &self.allow_cluster_dns)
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
            runtime: KubernetesRuntime::GVisor,
            sandbox_image: sandbox_image.into(),
            service_account_token: None,
            ca_pem: None,
            egress_proxy_url: None,
            mcp_gateway_url: None,
            allow_cluster_dns: false,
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
        }
    }

    /// Set the Kubernetes API bearer token (stored inside a zeroizing wrapper).
    pub fn set_service_account_token(&mut self, token: impl Into<String>) {
        self.service_account_token = Some(Zeroizing::new(token.into()));
    }

    /// Build configuration from standard in-cluster Kubernetes service-account files
    /// (`/var/run/secrets/kubernetes.io/serviceaccount`) and `KUBERNETES_SERVICE_{HOST,PORT}`.
    ///
    /// Sandbox Pods default to [`DEFAULT_NAMESPACE`] (`capsem-sandboxes`) unless
    /// `CAPSEM_K8S_NAMESPACE` is explicitly set; the controller's own service-account
    /// namespace file is deliberately ignored so untrusted sandboxes are never scheduled
    /// into the control-plane namespace.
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

        let token = read_bounded_zeroizing_string(
            &sa_dir.join("token"),
            MAX_SA_TOKEN_BYTES,
            "in-cluster service account token",
        )?;
        ensure!(!token.is_empty(), "in-cluster service account token is empty");

        let ca_pem = read_bounded_file(&sa_dir.join("ca.crt"), MAX_CA_BUNDLE_BYTES, "in-cluster CA bundle")?;
        ensure!(!ca_pem.is_empty(), "in-cluster CA bundle is empty");

        let namespace = non_empty("CAPSEM_K8S_NAMESPACE").unwrap_or_else(|| DEFAULT_NAMESPACE.to_string());

        let mut cfg = Self::new(api_server, sandbox_image);
        cfg.namespace = namespace;
        if let Some(gw_ns) = non_empty("CAPSEM_K8S_GATEWAY_NAMESPACE") {
            cfg.gateway_namespace = gw_ns;
        }
        cfg.service_account_token = Some(token);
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
                other => KubernetesRuntime::Custom(other.to_string()),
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
            ensure!(!token.is_empty(), "service_account_token must not be empty when set");
            ensure!(
                (token.len() as u64) <= MAX_SA_TOKEN_BYTES,
                "service_account_token exceeds maximum size of {MAX_SA_TOKEN_BYTES} bytes"
            );
            ensure!(
                token.bytes().all(|b| (0x21..=0x7e).contains(&b)),
                "service_account_token must contain only printable non-whitespace ASCII characters"
            );
        }

        validate_dns_label(&self.namespace, "namespace")?;
        validate_dns_label(&self.gateway_namespace, "gateway_namespace")?;
        ensure!(
            self.namespace != self.gateway_namespace,
            "sandbox namespace and gateway_namespace must be distinct to isolate sandbox Pods from gateways"
        );
        validate_dns_subdomain(self.runtime.runtime_class_name(), "runtime_class_name")?;
        validate_digest_pinned_image(&self.sandbox_image)?;
        ensure!(
            matches!(self.image_pull_policy.as_str(), "Always" | "IfNotPresent" | "Never"),
            "image_pull_policy must be Always, IfNotPresent, or Never: {:?}",
            self.image_pull_policy
        );
        ensure!(
            self.active_deadline_secs >= 30 && self.active_deadline_secs <= 86_400,
            "active_deadline_secs ({}) must be in [30, 86400]",
            self.active_deadline_secs
        );
        ensure!(
            self.termination_grace_period_secs <= 30,
            "termination_grace_period_secs ({}) must be in [0, 30]",
            self.termination_grace_period_secs
        );

        let workspace_bytes = parse_k8s_quantity_bytes(&self.workspace_size_limit, "workspace_size_limit")?;
        ensure!(
            (MIN_VOLUME_LIMIT_BYTES..=MAX_STORAGE_LIMIT_BYTES).contains(&workspace_bytes),
            "workspace_size_limit must be in [1Mi, 64Gi]: {:?}",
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
            (MIN_EPHEMERAL_STORAGE_BYTES..=MAX_STORAGE_LIMIT_BYTES).contains(&eph_bytes),
            "ephemeral_storage_limit must be in [256Mi, 64Gi]: {:?}",
            self.ephemeral_storage_limit
        );

        for (k, v) in &self.extra_labels {
            validate_k8s_label_key(k, "extra_labels")?;
            validate_k8s_label_value(v, "extra_labels")?;
            ensure!(
                !k.starts_with("capsem.dev/")
                    && k != "app.kubernetes.io/managed-by"
                    && k != "app.kubernetes.io/component",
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

        if let Some(proxy) = &self.egress_proxy_url {
            validate_api_url(proxy).context("invalid egress_proxy_url")?;
        }
        if let Some(mcp) = &self.mcp_gateway_url {
            validate_api_url(mcp).context("invalid mcp_gateway_url")?;
        }
        Ok(())
    }
}

/// Validate that a Kubernetes API or internal gateway URL is parsed cleanly, carries
/// no embedded credentials, control characters, query, fragment, or path traversal,
/// blocks link-local/IMDS and unspecified IP targets, and uses `https://`
/// (or numeric loopback-only `http://`).
pub fn validate_api_url(url: &str) -> Result<Url> {
    ensure!(!url.is_empty(), "URL must not be empty");
    ensure!(
        url == url.trim() && !url.chars().any(char::is_whitespace) && !url.bytes().any(|b| b < 0x20 || b == 0x7f),
        "URL must not contain whitespace or ASCII control characters"
    );

    let lower_raw = url.to_ascii_lowercase();
    let after_scheme = lower_raw
        .strip_prefix("https://")
        .or_else(|| lower_raw.strip_prefix("http://"))
        .context("URL must use https:// (or loopback-only http://)")?;
    ensure!(
        !after_scheme.is_empty() && !after_scheme.starts_with('/') && !url.contains('\\'),
        "URL authority must immediately follow scheme:// without extra slashes or backslashes"
    );
    let authority = after_scheme.split('/').next().unwrap_or("");
    ensure!(
        !authority.contains('@'),
        "URL authority must not contain '@' userinfo delimiters"
    );
    ensure!(
        !lower_raw.contains("..")
            && !lower_raw.contains("%2e")
            && !lower_raw.contains("%2f")
            && !lower_raw.contains("%5c"),
        "URL path must not contain traversal or encoded slash segments"
    );

    let parsed = Url::parse(url).context("invalid URL syntax")?;
    ensure!(
        parsed.username().is_empty() && parsed.password().is_none(),
        "URL must not embed userinfo credentials"
    );
    ensure!(
        parsed.query().is_none() && parsed.fragment().is_none(),
        "URL must not contain query parameters or fragments"
    );
    ensure!(parsed.port() != Some(0), "URL port must not be 0");

    let host = parsed.host_str().context("URL must include a host")?;
    let unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        ensure!(
            !is_forbidden_ip(ip),
            "URL must not target link-local/metadata or unspecified IP addresses: {ip}"
        );
    }

    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" => {
            let is_numeric_loopback = unbracketed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
            ensure!(
                is_numeric_loopback,
                "plaintext http:// URL is only permitted for exact numeric loopback IPs (127.0.0.1 / [::1])"
            );
            Ok(parsed)
        }
        scheme => bail!("URL scheme {scheme:?} is not supported; use https:// (or loopback http://)"),
    }
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    const AWS_IPV6_IMDS: Ipv6Addr = Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => {
            v6.is_unspecified()
                || v6 == AWS_IPV6_IMDS
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(is_forbidden_ipv4)
        }
    }
}

fn is_forbidden_ipv4(v4: Ipv4Addr) -> bool {
    v4.is_link_local() || v4.is_unspecified()
}

fn validate_service_host(host: &str) -> Result<()> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        ensure!(
            !is_forbidden_ip(ip),
            "KUBERNETES_SERVICE_HOST must not be a link-local or unspecified IP: {ip}"
        );
        return Ok(());
    }
    validate_dns_subdomain(host, "KUBERNETES_SERVICE_HOST")
}

/// Validate a Kubernetes RFC-1123 DNS label (`[a-z0-9]`, `-`, max 63 chars).
pub fn validate_dns_label(value: &str, field: &str) -> Result<()> {
    ensure!(
        !value.is_empty() && value.len() <= 63,
        "{field} must be 1..=63 characters: {value:?}"
    );
    let bytes = value.as_bytes();
    ensure!(
        bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit(),
        "{field} must start with an ASCII lowercase letter or digit: {value:?}"
    );
    ensure!(
        bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit(),
        "{field} must end with an ASCII lowercase letter or digit: {value:?}"
    );
    ensure!(
        bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-'),
        "{field} contains invalid RFC-1123 label characters: {value:?}"
    );
    Ok(())
}

/// Validate a Kubernetes RFC-1123 DNS subdomain (`[a-z0-9.-]`, max 253 chars).
pub fn validate_dns_subdomain(value: &str, field: &str) -> Result<()> {
    ensure!(
        !value.is_empty() && value.len() <= 253,
        "{field} must be 1..=253 characters: {value:?}"
    );
    for segment in value.split('.') {
        validate_dns_label(segment, field)?;
    }
    Ok(())
}

/// Validate a Kubernetes label key (`[prefix/]name`).
pub fn validate_k8s_label_key(key: &str, field: &str) -> Result<()> {
    ensure!(!key.is_empty(), "{field} label key must not be empty");
    let name = if let Some((prefix, name)) = key.split_once('/') {
        ensure!(!name.contains('/'), "{field} label key has multiple '/': {key:?}");
        validate_dns_subdomain(prefix, field)?;
        name
    } else {
        key
    };
    validate_k8s_label_segment(name, field, false)
}

/// Validate a Kubernetes label value (0..=63 chars, `[A-Za-z0-9-_.]` starting/ending alphanumeric).
pub fn validate_k8s_label_value(value: &str, field: &str) -> Result<()> {
    validate_k8s_label_segment(value, field, true)
}

fn validate_k8s_label_segment(value: &str, field: &str, allow_empty: bool) -> Result<()> {
    if value.is_empty() {
        ensure!(allow_empty, "{field} segment must not be empty");
        return Ok(());
    }
    ensure!(value.len() <= 63, "{field} segment exceeds 63 characters: {value:?}");
    let bytes = value.as_bytes();
    ensure!(
        bytes[0].is_ascii_alphanumeric() && bytes[bytes.len() - 1].is_ascii_alphanumeric(),
        "{field} segment must start and end with ASCII alphanumeric characters: {value:?}"
    );
    ensure!(
        bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.')),
        "{field} segment contains invalid Kubernetes label characters: {value:?}"
    );
    Ok(())
}

fn validate_toleration(tol: &PodToleration) -> Result<()> {
    ensure!(
        matches!(tol.operator.as_str(), "Equal" | "Exists"),
        "toleration operator must be Equal or Exists: {:?}",
        tol.operator
    );
    ensure!(
        matches!(
            tol.effect.as_str(),
            "" | "NoSchedule" | "PreferNoSchedule" | "NoExecute"
        ),
        "toleration effect is invalid: {:?}",
        tol.effect
    );
    if tol.key.is_empty() {
        ensure!(
            tol.operator == "Exists",
            "toleration with empty key must use operator Exists"
        );
    } else {
        validate_k8s_label_key(&tol.key, "tolerations.key")?;
    }
    if tol.operator == "Exists" {
        ensure!(
            tol.value.is_none(),
            "toleration with operator Exists must not specify a value"
        );
    } else if let Some(val) = &tol.value {
        validate_k8s_label_value(val, "tolerations.value")?;
    }
    Ok(())
}

/// Parse a strict positive Kubernetes storage quantity (`Ki`, `Mi`, `Gi`, `Ti`, `k`, `M`, `G`, `T`, or raw bytes).
pub fn parse_k8s_quantity_bytes(qty: &str, field: &str) -> Result<u64> {
    ensure!(
        !qty.is_empty() && qty == qty.trim(),
        "{field} must be a non-empty Kubernetes quantity without whitespace: {qty:?}"
    );
    let digit_end = qty.bytes().take_while(u8::is_ascii_digit).count();
    ensure!(digit_end > 0, "{field} must start with ASCII digits: {qty:?}");
    let number: u64 = qty[..digit_end]
        .parse()
        .with_context(|| format!("{field} integer overflow or invalid digits: {qty:?}"))?;
    let suffix = &qty[digit_end..];
    let multiplier: u64 = match suffix {
        "" => 1,
        "Ki" => 1024,
        "Mi" => 1024 * 1024,
        "Gi" => 1024 * 1024 * 1024,
        "Ti" => 1024_u64.pow(4),
        "k" => 1_000,
        "M" => 1_000_000,
        "G" => 1_000_000_000,
        "T" => 1_000_000_000_000,
        other => bail!("{field} has unsupported Kubernetes quantity suffix {other:?} in {qty:?}"),
    };
    let bytes = number
        .checked_mul(multiplier)
        .with_context(|| format!("{field} byte size overflow: {qty:?}"))?;
    ensure!(bytes > 0, "{field} must be greater than zero: {qty:?}");
    Ok(bytes)
}

/// Enforce supply-chain digest pinning with strict OCI reference grammar
/// (`[registry/]<repo>[:tag]@sha256:<64 lowercase hex>`).
pub fn validate_digest_pinned_image(image: &str) -> Result<()> {
    ensure!(
        !image.is_empty()
            && image == image.trim()
            && !image.chars().any(char::is_whitespace)
            && !image.bytes().any(|b| b < 0x20 || b == 0x7f),
        "sandbox image must not be empty or contain whitespace or control characters: {image:?}"
    );
    let Some((repo_and_tag, digest)) = image.split_once("@sha256:") else {
        bail!("sandbox image must be pinned by sha256 digest (<image>@sha256:<64 hex>): {image:?}");
    };
    ensure!(
        !repo_and_tag.is_empty() && !repo_and_tag.contains('@'),
        "sandbox image repository is empty or contains stray '@': {image:?}"
    );
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "sandbox image sha256 digest must be 64 lowercase hex characters: {image:?}"
    );

    // Separate an optional `:tag` attached to the final path segment (ignoring registry `:port`).
    let last_slash = repo_and_tag.rfind('/');
    let (repo_path, optional_tag) = match last_slash {
        Some(idx) => match repo_and_tag[idx + 1..].split_once(':') {
            Some((name, tag)) => (&repo_and_tag[..idx + 1 + name.len()], Some(tag)),
            None => (repo_and_tag, None),
        },
        None => match repo_and_tag.split_once(':') {
            Some((name, tag)) => (name, Some(tag)),
            None => (repo_and_tag, None),
        },
    };

    if let Some(tag) = optional_tag {
        ensure!(
            !tag.is_empty()
                && tag.len() <= 128
                && (tag.as_bytes()[0].is_ascii_alphanumeric() || tag.as_bytes()[0] == b'_')
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')),
            "sandbox image tag contains invalid OCI characters: {image:?}"
        );
    }

    ensure!(
        !repo_path.is_empty() && repo_path.len() <= 255 && !repo_path.starts_with('/') && !repo_path.ends_with('/'),
        "sandbox image repository path is invalid: {image:?}"
    );

    let segments: Vec<&str> = repo_path.split('/').collect();
    ensure!(
        segments.iter().all(|s| !s.is_empty() && *s != "." && *s != ".."),
        "sandbox image repository contains empty or traversal path segments: {image:?}"
    );

    let path_start = if segments.len() > 1
        && (segments[0].contains('.') || segments[0].contains(':') || segments[0] == "localhost")
    {
        validate_oci_registry_host(segments[0], image)?;
        1
    } else {
        0
    };
    ensure!(
        path_start < segments.len(),
        "sandbox image is missing a repository name after registry host: {image:?}"
    );
    for seg in &segments[path_start..] {
        validate_oci_repo_segment(seg, image)?;
    }
    Ok(())
}

fn validate_oci_registry_host(authority: &str, full_image: &str) -> Result<()> {
    let (host, port, bracketed_v6) = if authority.starts_with('[') {
        let Some(end) = authority.find(']') else {
            bail!("sandbox image registry has unclosed IPv6 bracket: {full_image:?}");
        };
        let host = &authority[1..end];
        let rest = &authority[end + 1..];
        let port = if rest.is_empty() {
            None
        } else if let Some(p) = rest.strip_prefix(':') {
            Some(p)
        } else {
            bail!("sandbox image registry has invalid suffix after IPv6 host: {full_image:?}");
        };
        (host, port, true)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, Some(p), false)
    } else {
        (authority, None, false)
    };

    if let Some(p) = port {
        ensure!(
            p.parse::<u16>().is_ok_and(|n| n > 0),
            "sandbox image registry port is invalid: {full_image:?}"
        );
    }
    if bracketed_v6 {
        ensure!(
            host.parse::<Ipv6Addr>().is_ok(),
            "sandbox image registry bracketed host must be a valid IPv6 address: {full_image:?}"
        );
        return Ok(());
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return Ok(());
    }
    validate_dns_subdomain(&host.to_ascii_lowercase(), "sandbox image registry")
}

fn validate_oci_repo_segment(seg: &str, full_image: &str) -> Result<()> {
    let bytes = seg.as_bytes();
    ensure!(
        !bytes.is_empty()
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && (bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit()),
        "sandbox image repository segment must start and end with lowercase ASCII alphanumeric: {full_image:?}"
    );
    ensure!(
        bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'.' | b'_' | b'-')),
        "sandbox image repository segment contains invalid OCI characters: {full_image:?}"
    );
    Ok(())
}

/// Convert an arbitrary `session_id` into a deterministic, collision-free RFC-1123 DNS label.
///
/// Always appends a 12-hex-char (48-bit) BLAKE3 suffix derived from the exact `session_id`
/// bytes so distinct session IDs (such as `"sess_1"` vs `"sess-1"` or shared prefixes
/// exceeding the 63-character Kubernetes label limit) can never alias to the same resource name.
pub fn sanitize_pod_name(prefix: &str, session_id: &str) -> Result<String> {
    validate_dns_label(prefix, "prefix")?;
    ensure!(
        prefix.len() <= 50,
        "prefix must be at most 50 characters to accommodate collision-free suffix: {prefix:?}"
    );

    let mut slug = String::with_capacity(session_id.len());
    for ch in session_id.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '-' | '_' | '.') && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let trimmed = slug.trim_matches('-');
    ensure!(
        !trimmed.is_empty(),
        "session_id contains no RFC-1123 characters: {session_id:?}"
    );

    let digest = capsem_crypto::blake3::hash(session_id.as_bytes());
    let mut hash_hex = String::with_capacity(12);
    for byte in &digest.as_bytes()[..6] {
        use std::fmt::Write as _;
        let _ = write!(&mut hash_hex, "{byte:02x}");
    }

    // Budget: `{prefix}-{slug}-{hash12}` <= 63 chars.
    let max_slug = 63usize.saturating_sub(prefix.len() + 1 + 1 + hash_hex.len());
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
    let file = File::open(path).with_context(|| format!("failed to open {label}: {}", path.display()))?;
    let mut buf = Zeroizing::new(Vec::new());
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .with_context(|| format!("failed to read {label}: {}", path.display()))?;
    ensure!(
        (buf.len() as u64) <= max_bytes,
        "{label} exceeds maximum allowed size of {max_bytes} bytes"
    );
    Ok(buf)
}

fn read_bounded_zeroizing_string(path: &Path, max_bytes: u64, label: &str) -> Result<Zeroizing<String>> {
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
