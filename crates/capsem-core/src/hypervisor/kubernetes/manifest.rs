//! Hardened Kubernetes manifest synthesis for Capsem sandbox sessions.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};
use reqwest::Url;
use serde_json::{json, Value};

use crate::vm::config::VmConfig;

use super::config::{
    parse_k8s_quantity_bytes, sanitize_pod_name, validate_k8s_label_value, validate_session_id, KubernetesConfig,
    MAX_SANDBOX_CPU_COUNT, MAX_SANDBOX_RAM_MIB, MIN_APP_RAM_RESERVE_MIB, MIN_SANDBOX_RAM_MIB, SANDBOX_NON_ROOT_UID,
};

const MIB: u64 = 1024 * 1024;

/// Label key tagging every Kubernetes object belonging to a Capsem session.
pub const LABEL_SESSION: &str = "capsem.dev/session";

/// Label key identifying the runtime isolation class of a sandbox Pod.
pub const LABEL_RUNTIME: &str = "capsem.dev/runtime";

/// Label key toggled to `"true"` to remove the Pod from the allow `NetworkPolicy`.
pub const LABEL_QUARANTINED: &str = "capsem.dev/quarantined";

/// Complete set of Kubernetes objects synthesized for one Capsem sandbox session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodManifestBundle {
    pub session_id: String,
    pub namespace: String,
    pub pod_name: String,
    pub service_account_name: String,
    pub network_policy_name: String,
    pub quarantine_policy_name: String,
    pub service_account: Value,
    pub network_policy: Value,
    pub quarantine_policy: Value,
    pub pod: Value,
}

/// Synthesize a hardened, Pod-Security-`restricted` Kubernetes object bundle
/// from a Capsem [`KubernetesConfig`] and [`VmConfig`].
///
/// Only `vm_config.cpu_count`, `vm_config.ram_bytes` (must be exact MiB alignment),
/// and `vm_config.serial_log` (consumed by `KubernetesHypervisor::boot_session`) are
/// used by the Kubernetes backend. `vm_config.kernel_path` is ignored because Pods
/// boot `config.sandbox_image`; all other optional VM storage, hash, cmdline,
/// VirtioFS, checkpoint, and `vsock_ports` inputs are rejected fail-closed.
///
/// Security invariants enforced unconditionally (network rules require a
/// `NetworkPolicy`-enforcing CNI plugin such as Cilium or Calico):
/// - Allowlisted `runtimeClassName` (`gvisor` / `kata-clh` by default; never `runc`/`crun`/`youki`)
/// - Digest-pinned container image (`@sha256:...`)
/// - `automountServiceAccountToken: false`, `enableServiceLinks: false`, `shareProcessNamespace: false`
/// - `hostNetwork: false`, `hostPID: false`, `hostIPC: false` (plus `hostUsers: false` when `isolate_user_namespace`)
/// - `runAsNonRoot: true`, `runAsUser: 65532`, `runAsGroup: 65532`, `fsGroup: 65532`,
///   `fsGroupChangePolicy: "OnRootMismatch"`
/// - `readOnlyRootFilesystem: true`, `allowPrivilegeEscalation: false`, `procMount: "Default"`
/// - `capabilities.drop: ["ALL"]`, `seccompProfile.type: "RuntimeDefault"`
/// - Size-capped `emptyDir` volumes for `/tmp` (Memory, leaving >= 128 MiB app RAM) and
///   `/workspace` (<= `ephemeral_storage_limit`) only (zero `hostPath`)
/// - Explicit CPU/memory/ephemeral-storage requests and limits and bounded `terminationGracePeriodSeconds` (1..=30)
/// - Unconditional per-session deny-all `NetworkPolicy` matching `capsem.dev/session` alone
///   (so removing or corrupting `capsem.dev/quarantined` can never leave the Pod un-isolated)
/// - Per-session allow `NetworkPolicy` matching `capsem.dev/session` + `capsem.dev/quarantined: "false"`
///   permitting only configured gateway `targetPort`s on `gateway_pod_selector` Pods in
///   `gateway_namespace` (plus opt-in CoreDNS UDP/TCP 53 & 5353 when `allow_cluster_dns = true`)
pub fn synthesize_sandbox_bundle(
    config: &KubernetesConfig,
    session_id: &str,
    vm_config: &VmConfig,
    vsock_ports: &[u32],
) -> Result<PodManifestBundle> {
    config.validate()?;
    validate_session_id(session_id)?;
    ensure!(
        vsock_ports.is_empty(),
        "Kubernetes sandbox backend does not support virtio-vsock ports; configure egress_proxy_url / mcp_gateway_url instead"
    );
    ensure!(
        vm_config.cpu_count >= 1 && vm_config.cpu_count <= MAX_SANDBOX_CPU_COUNT,
        "cpu_count ({}) must be in [1, {MAX_SANDBOX_CPU_COUNT}]",
        vm_config.cpu_count
    );
    let min_ram_bytes = MIN_SANDBOX_RAM_MIB * MIB;
    let max_ram_bytes = MAX_SANDBOX_RAM_MIB * MIB;
    ensure!(
        (min_ram_bytes..=max_ram_bytes).contains(&vm_config.ram_bytes),
        "ram_bytes ({}) must be in [{min_ram_bytes}, {max_ram_bytes}] bytes ({MIN_SANDBOX_RAM_MIB}..={MAX_SANDBOX_RAM_MIB} MiB)",
        vm_config.ram_bytes
    );
    ensure!(
        vm_config.ram_bytes.is_multiple_of(MIB),
        "ram_bytes ({}) must be an exact multiple of 1 MiB ({MIB} bytes)",
        vm_config.ram_bytes
    );
    let ram_mib = vm_config.ram_bytes / MIB;
    let tmp_bytes = parse_k8s_quantity_bytes(&config.tmp_size_limit, "tmp_size_limit")?;
    let max_tmp_for_ram = vm_config.ram_bytes.saturating_sub(MIN_APP_RAM_RESERVE_MIB * MIB);
    ensure!(
        tmp_bytes <= max_tmp_for_ram,
        "memory-backed tmp_size_limit ({}) must leave at least {MIN_APP_RAM_RESERVE_MIB}Mi of application RAM inside ram_bytes ({ram_mib}Mi)",
        config.tmp_size_limit
    );
    ensure!(
        vm_config.virtio_fs_shares.is_empty(),
        "Kubernetes sandbox backend does not support host virtio_fs_shares"
    );
    ensure!(
        vm_config.checkpoint_path.is_none(),
        "Kubernetes sandbox backend does not support VM checkpoint_path restore"
    );
    ensure!(
        vm_config.initrd_path.is_none(),
        "Kubernetes sandbox backend does not support initrd_path"
    );
    ensure!(
        vm_config.disk_path.is_none(),
        "Kubernetes sandbox backend does not support disk_path"
    );
    ensure!(
        vm_config.scratch_disk_path.is_none(),
        "Kubernetes sandbox backend does not support scratch_disk_path"
    );
    ensure!(
        vm_config.machine_identifier_path.is_none(),
        "Kubernetes sandbox backend does not support machine_identifier_path"
    );
    ensure!(
        vm_config.expected_kernel_hash.is_none()
            && vm_config.expected_initrd_hash.is_none()
            && vm_config.expected_disk_hash.is_none(),
        "Kubernetes sandbox backend does not support local VM asset hashes; pin sandbox_image by @sha256 digest"
    );
    ensure!(
        vm_config.kernel_cmdline.is_empty(),
        "Kubernetes sandbox backend does not support kernel_cmdline"
    );

    let pod_name = sanitize_pod_name("capsem-sbx", session_id)?;
    let service_account_name = sanitize_pod_name("capsem-sa", session_id)?;
    let network_policy_name = sanitize_pod_name("capsem-net", session_id)?;
    let quarantine_policy_name = sanitize_pod_name("capsem-qtn", session_id)?;
    let session_label = sanitize_pod_name("s", session_id)?;

    let runtime_class = config.runtime.runtime_class_name();
    let runtime_label = if validate_k8s_label_value(runtime_class, LABEL_RUNTIME).is_ok() {
        runtime_class.to_string()
    } else {
        sanitize_pod_name("rt", runtime_class)?
    };

    let mut labels = config.extra_labels.clone();
    labels.insert("app.kubernetes.io/part-of".to_string(), "capsem".to_string());
    labels.insert("app.kubernetes.io/managed-by".to_string(), "capsem".to_string());
    labels.insert("app.kubernetes.io/component".to_string(), "sandbox".to_string());
    labels.insert(LABEL_SESSION.to_string(), session_label.clone());
    labels.insert(LABEL_RUNTIME.to_string(), runtime_label);
    labels.insert(LABEL_QUARANTINED.to_string(), "false".to_string());

    let mut annotations = BTreeMap::new();
    annotations.insert("capsem.dev/runtime-class".to_string(), runtime_class.to_string());

    let mut env = vec![
        json!({ "name": "CAPSEM_SESSION_ID", "value": session_id }),
        json!({ "name": "CAPSEM_BACKEND", "value": "kubernetes" }),
        json!({ "name": "HOME", "value": "/workspace" }),
        json!({ "name": "TMPDIR", "value": "/tmp" }),
    ];
    let mut gateway_ports = BTreeSet::new();
    let mut mcp_host: Option<String> = None;
    if let Some(mcp) = &config.mcp_gateway_url {
        let parsed = Url::parse(mcp).context("invalid mcp_gateway_url")?;
        let url_port = parsed
            .port_or_known_default()
            .with_context(|| format!("could not determine TCP port for mcp_gateway_url: {mcp:?}"))?;
        gateway_ports.insert(config.mcp_gateway_target_port.unwrap_or(url_port));
        if let Some(host) = parsed.host_str() {
            mcp_host = Some(host.trim_start_matches('[').trim_end_matches(']').to_string());
        }
    }
    if let Some(proxy) = &config.egress_proxy_url {
        let url_port = extract_gateway_port(proxy, "egress_proxy_url")?;
        gateway_ports.insert(config.egress_proxy_target_port.unwrap_or(url_port));
        let mut no_proxy = String::from("127.0.0.1,localhost,::1");
        if let Some(host) = &mcp_host {
            no_proxy.push(',');
            no_proxy.push_str(host);
        }
        env.push(json!({ "name": "HTTPS_PROXY", "value": proxy }));
        env.push(json!({ "name": "HTTP_PROXY", "value": proxy }));
        env.push(json!({ "name": "https_proxy", "value": proxy }));
        env.push(json!({ "name": "http_proxy", "value": proxy }));
        env.push(json!({ "name": "CAPSEM_EGRESS_PROXY", "value": proxy }));
        env.push(json!({ "name": "NO_PROXY", "value": no_proxy }));
        env.push(json!({ "name": "no_proxy", "value": no_proxy }));
    }
    if let Some(mcp) = &config.mcp_gateway_url {
        env.push(json!({ "name": "CAPSEM_MCP_GATEWAY", "value": mcp }));
    }

    let cpu_limit = format!("{}000m", vm_config.cpu_count);
    let cpu_request = format!("{}m", u64::from(vm_config.cpu_count) * 250);
    let mem_limit = format!("{ram_mib}Mi");
    let mem_request = format!("{}Mi", (ram_mib / 2).max(128));

    let mut container = json!({
        "name": "sandbox",
        "image": config.sandbox_image,
        "imagePullPolicy": config.image_pull_policy,
        "workingDir": "/workspace",
        "stdin": false,
        "tty": false,
        "env": env,
        "resources": {
            "requests": {
                "cpu": cpu_request,
                "memory": mem_request,
                "ephemeral-storage": "256Mi"
            },
            "limits": {
                "cpu": cpu_limit,
                "memory": mem_limit,
                "ephemeral-storage": config.ephemeral_storage_limit
            }
        },
        "securityContext": {
            "runAsNonRoot": true,
            "runAsUser": SANDBOX_NON_ROOT_UID,
            "runAsGroup": SANDBOX_NON_ROOT_UID,
            "readOnlyRootFilesystem": true,
            "allowPrivilegeEscalation": false,
            "privileged": false,
            "procMount": "Default",
            "capabilities": {
                "drop": ["ALL"]
            },
            "seccompProfile": {
                "type": "RuntimeDefault"
            }
        },
        "volumeMounts": [
            { "name": "workspace", "mountPath": "/workspace" },
            { "name": "tmp", "mountPath": "/tmp" }
        ]
    });
    if !config.command.is_empty() {
        container["command"] = json!(config.command);
    }

    let mut pod_spec = json!({
        "runtimeClassName": runtime_class,
        "serviceAccountName": service_account_name,
        "automountServiceAccountToken": false,
        "enableServiceLinks": false,
        "shareProcessNamespace": false,
        "restartPolicy": "Never",
        "activeDeadlineSeconds": config.active_deadline_secs,
        "terminationGracePeriodSeconds": config.termination_grace_period_secs,
        "hostNetwork": false,
        "hostPID": false,
        "hostIPC": false,
        "securityContext": {
            "runAsNonRoot": true,
            "runAsUser": SANDBOX_NON_ROOT_UID,
            "runAsGroup": SANDBOX_NON_ROOT_UID,
            "fsGroup": SANDBOX_NON_ROOT_UID,
            "fsGroupChangePolicy": "OnRootMismatch",
            "seccompProfile": {
                "type": "RuntimeDefault"
            }
        },
        "containers": [container],
        "volumes": [
            {
                "name": "workspace",
                "emptyDir": {
                    "sizeLimit": config.workspace_size_limit
                }
            },
            {
                "name": "tmp",
                "emptyDir": {
                    "medium": "Memory",
                    "sizeLimit": config.tmp_size_limit
                }
            }
        ]
    });
    if config.isolate_user_namespace {
        pod_spec["hostUsers"] = json!(false);
    }
    if !config.node_selector.is_empty() {
        pod_spec["nodeSelector"] = json!(config.node_selector);
    }
    if !config.tolerations.is_empty() {
        pod_spec["tolerations"] = json!(config.tolerations);
    }

    let service_account = json!({
        "apiVersion": "v1",
        "kind": "ServiceAccount",
        "metadata": {
            "name": service_account_name,
            "namespace": config.namespace,
            "labels": labels
        },
        "automountServiceAccountToken": false
    });

    let mut egress_rules = Vec::new();
    if config.allow_cluster_dns {
        // Port 5353 is included solely as the standard non-root CoreDNS container targetPort
        // (NetworkPolicy is evaluated post-DNAT). Destination peers remain strictly scoped to
        // kube-system Pods matching k8s-app=kube-dns (not multicast mDNS 224.0.0.251).
        egress_rules.push(json!({
            "to": [
                {
                    "namespaceSelector": {
                        "matchLabels": {
                            "kubernetes.io/metadata.name": "kube-system"
                        }
                    },
                    "podSelector": {
                        "matchLabels": {
                            "k8s-app": "kube-dns"
                        }
                    }
                }
            ],
            "ports": [
                { "protocol": "UDP", "port": 53 },
                { "protocol": "TCP", "port": 53 },
                { "protocol": "UDP", "port": 5353 },
                { "protocol": "TCP", "port": 5353 }
            ]
        }));
    }
    if !gateway_ports.is_empty() {
        let port_entries: Vec<Value> = gateway_ports
            .iter()
            .map(|&port| json!({ "protocol": "TCP", "port": port }))
            .collect();
        egress_rules.push(json!({
            "to": [
                {
                    "namespaceSelector": {
                        "matchLabels": {
                            "kubernetes.io/metadata.name": config.gateway_namespace
                        }
                    },
                    "podSelector": {
                        "matchLabels": config.gateway_pod_selector
                    }
                }
            ],
            "ports": port_entries
        }));
    }

    let network_policy = json!({
        "apiVersion": "networking.k8s.io/v1",
        "kind": "NetworkPolicy",
        "metadata": {
            "name": network_policy_name,
            "namespace": config.namespace,
            "labels": labels
        },
        "spec": {
            "podSelector": {
                "matchLabels": {
                    LABEL_SESSION: session_label,
                    LABEL_QUARANTINED: "false"
                }
            },
            "policyTypes": ["Ingress", "Egress"],
            "ingress": [],
            "egress": egress_rules
        }
    });

    // Unconditional per-session deny policy: matches LABEL_SESSION regardless of
    // LABEL_QUARANTINED. Because NetworkPolicies are additive, removing or corrupting
    // the quarantine label drops the Pod out of `network_policy` above while keeping
    // it strictly selected and isolated here.
    let quarantine_policy = json!({
        "apiVersion": "networking.k8s.io/v1",
        "kind": "NetworkPolicy",
        "metadata": {
            "name": quarantine_policy_name,
            "namespace": config.namespace,
            "labels": labels
        },
        "spec": {
            "podSelector": {
                "matchLabels": {
                    LABEL_SESSION: session_label
                }
            },
            "policyTypes": ["Ingress", "Egress"],
            "ingress": [],
            "egress": []
        }
    });

    let pod = json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": pod_name,
            "namespace": config.namespace,
            "labels": labels,
            "annotations": annotations
        },
        "spec": pod_spec
    });

    Ok(PodManifestBundle {
        session_id: session_id.to_string(),
        namespace: config.namespace.clone(),
        pod_name,
        service_account_name,
        network_policy_name,
        quarantine_policy_name,
        service_account,
        network_policy,
        quarantine_policy,
        pod,
    })
}

fn extract_gateway_port(raw_url: &str, field: &str) -> Result<u16> {
    let parsed = Url::parse(raw_url).with_context(|| format!("invalid {field}"))?;
    parsed
        .port_or_known_default()
        .with_context(|| format!("could not determine TCP port for {field}: {raw_url:?}"))
}
