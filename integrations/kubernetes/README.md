# Capsem Kubernetes Sandbox Integration (Experimental)

> **Status:** Experimental library-only backend (`capsem_core::hypervisor::kubernetes`).
> It is not yet wired into `capsem-process`, `capsem-service`, `capsem-gateway`, or the
> `capsem` CLI, and does not yet implement virtio-vsock tunneling or interactive Pod
> `exec` (non-empty `vsock_ports` are rejected fail-closed and `input_fd()` returns `-1`).

Run Capsem agent sandboxes as hardened, ephemeral Kubernetes Pods using an allowlisted,
sandboxed `RuntimeClass` — **`gvisor` (`runsc`, configured with `platform = "systrap"`
on each node)** by default (requiring no `/dev/kvm` or nested virtualization on cloud VMs)
or **`kata-clh` (Kata Containers)** on bare-metal or nested-virtualization nodes.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the threat model, ordering invariants, and
caveats.

## Architecture Mapping (Local VM -> Kubernetes)

| Capsem VM Primitive | Kubernetes Backend Equivalent |
|---|---|
| Apple VZ / KVM micro-VM | Ephemeral `Pod` with `runtimeClassName: gvisor` (`runsc`) or `kata-clh` |
| Read-only guest rootfs (`EROFS`) | Digest-pinned OCI image (`@sha256:...`) with `readOnlyRootFilesystem: true` |
| Ephemeral scratch disk | Size-limited `emptyDir` (`/workspace`) + memory-backed `emptyDir` (`/tmp`), no `hostPath` |
| Per-VM identity & isolation | Dedicated per-session `ServiceAccount` (`automountServiceAccountToken: false`, zero RBAC) |
| Host-side MITM / DNS proxy over vsock | Default-deny `NetworkPolicy` permitting only configured gateway `targetPort`s (+ opt-in CoreDNS); requires an enforcing CNI |
| Immediate VM stop / network kill | Label-triggered quarantine (`capsem.dev/quarantined: "true"`) + immediate allow-policy removal + ordered fail-closed teardown |
| Serial console (`SerialConsole`) | Streaming `follow=true&timestamps=true` Pod `/log` pump (plus one-shot bounded `sync_logs()`), read-only (`input_fd() == -1`) |
| Lifecycle state & exit code | `watch=true` Pod status stream + `refresh_state()` inspecting phase, container termination, and waiting reasons |

## Security Baseline Enforced by `capsem_core::hypervisor::kubernetes`

Every Pod synthesized by `synthesize_sandbox_bundle` targets Pod Security Standards
`restricted` (network restrictions depend on a `NetworkPolicy`-enforcing CNI):

- `runtimeClassName` validated against `allowed_runtime_classes` (`gvisor` and `kata-clh`
  by default; `runc`, `crun`, and `youki` are unconditionally rejected)
- Image pinned by immutable `sha256` digest (`@sha256:<64 hex>`) with strict OCI reference validation
- `runAsNonRoot: true`, `runAsUser: 65532`, `runAsGroup: 65532`, `fsGroup: 65532`,
  `fsGroupChangePolicy: "OnRootMismatch"`
- `readOnlyRootFilesystem: true`, `allowPrivilegeEscalation: false`, `privileged: false`, `procMount: Default`
- `capabilities.drop: ["ALL"]` (no added capabilities), `seccompProfile.type: RuntimeDefault`
- `automountServiceAccountToken: false`, `enableServiceLinks: false`, `shareProcessNamespace: false`,
  `hostNetwork/hostPID/hostIPC: false` (plus optional `hostUsers: false` via `isolate_user_namespace`)
- Execution deadline from Pod start via `activeDeadlineSeconds` (Kubernetes stops the Pod
  when the deadline expires; it does not auto-delete bare Pods — use `stop_async()` / `stop()`,
  backed by best-effort Pod `ownerReferences` garbage collection for companion objects)
- Bounded `terminationGracePeriodSeconds` (`1..=30`, default `5`), exact MiB-aligned `ram_bytes`,
  `/tmp` capped to leave at least `128Mi` of application RAM, and `workspace_size_limit <= ephemeral_storage_limit`
  (capped at `16Gi` to match `LimitRange`)
- Default-closed DNS egress (`allow_cluster_dns = false`); gateway URLs must use `https://`
  and an IP literal unless `allow_cluster_dns = true` (which opens CoreDNS UDP/TCP `53` and
  non-root container `targetPort` `5353` strictly to `kube-system` `k8s-app=kube-dns`)
- Gateway `NetworkPolicy` egress uses explicit `targetPort`s (`egress_proxy_target_port` /
  `mcp_gateway_target_port`, defaulting to the URL port) because `NetworkPolicy` is evaluated
  post-DNAT
- TLS 1.2+ to the Kubernetes API server pinned to `ca_pem` by default (opt-in `allow_public_ca_roots`
  for public WebPKI endpoints), ambient proxy bypass (`no_proxy`), redirect rejection,
  connect-time DNS SSRF filtering, and automatic projected ServiceAccount token rotation
- Fail-closed ordered teardown with UID preconditions: patches `capsem.dev/quarantined=true`,
  removes the allow `NetworkPolicy` while keeping the unconditional per-session deny policy
  active, deletes the Pod, waits for `GET Pod` `404` (or UID change) under a hard deadline,
  and only then removes the deny policy and `ServiceAccount`

## Hard Prerequisites & Cluster Labeling

1. **`NetworkPolicy`-enforcing CNI (required):** Install and verify an enforcing CNI such as
   Cilium or Calico. Non-enforcing CNIs silently accept `NetworkPolicy` objects without
   blocking traffic. Verify after applying `manifests/networkpolicy-default-deny.yaml` that a
   probe Pod in `capsem-sandboxes` cannot reach the API server, node metadata, or external IPs.
   Note that there can be a brief startup delay while a CNI agent programs newly created
   policies, and iptables-based CNIs may not sever already-established TCP flows on label
   changes (prefer Cilium or delete the Pod immediately after quarantining).
2. **Sandbox nodes & runtimes:** Install `runsc` (with `platform = "systrap"` configured in
   the node's containerd/`runsc` config — `RuntimeClass` cannot enforce the platform) or
   `kata-clh` on dedicated worker nodes. Label nodes `capsem.dev/gvisor=true` or
   `capsem.dev/kata=true` and taint them `capsem.dev/sandbox=true:NoSchedule`.
3. **Gateway Pod labels:** Gateway Pods in `gateway_namespace` (default `capsem-system`)
   must carry both `app.kubernetes.io/part-of: capsem` and `app.kubernetes.io/component: gateway`
   (matching the default `gateway_pod_selector`).
4. **Separate controller namespace:** Run the controller's `ServiceAccount` (`capsem-controller`)
   in `capsem-system` (not `capsem-sandboxes`; `from_in_cluster_env()` reads the projected
   `namespace` file when present and retains it so `KubernetesConfig::validate()` rejects
   running sandboxes in the controller's own namespace as well as `kube-system`, `kube-public`,
   and `kube-node-lease`).
5. **Custom sandbox namespace:** If you override `CAPSEM_K8S_NAMESPACE` (or
   `KubernetesConfig::namespace`), apply the baseline namespace `NetworkPolicy`, RBAC, quota,
   and admission policy selector for that namespace before launching sandboxes.
6. **Admission enforcement (choose one):**
   - **Native `ValidatingAdmissionPolicy` (recommended, zero CRDs):**
     `manifests/validating-admission-policy.yaml` requires Kubernetes `>= 1.30`
     (`admissionregistration.k8s.io/v1`).
   - **Kyverno `ValidatingPolicy`:** `manifests/kyverno-restricted-sandbox.yaml` requires
     Kyverno `>= 1.17` (`policies.kyverno.io/v1`; `v1beta1` was introduced in Kyverno 1.16,
     not 1.15).
   - If you customize `gateway_namespace`, `gateway_pod_selector`, or `RuntimeClass` names,
     update the admission policy to match.
7. **Tetragon telemetry (optional, audit-only):** `manifests/tetragon-sandbox-policy.yaml`
   requires Cilium Tetragon (`cilium.io/v1alpha1`) and records `action: Post` audit events
   only (do not switch `sys_ptrace` or `sys_mount` to `Sigkill` without excluding runtime
   binaries via `matchBinaries`).

## Manifests

Apply the baseline manifests under `manifests/` before running `KubernetesHypervisor`:

```bash
kubectl apply -f manifests/namespace.yaml
kubectl apply -f manifests/rbac-controller.yaml
kubectl apply -f manifests/runtimeclass-gvisor.yaml          # or manifests/runtimeclass-kata.yaml
kubectl apply -f manifests/networkpolicy-default-deny.yaml
kubectl apply -f manifests/validating-admission-policy.yaml  # K8s >= 1.30 (or kyverno-restricted-sandbox.yaml for Kyverno >= 1.17)
kubectl apply -f manifests/tetragon-sandbox-policy.yaml      # optional audit-only telemetry
```

## Rust API Usage

```rust,no_run
use std::path::PathBuf;
use std::time::Duration;

use capsem_core::hypervisor::kubernetes::{KubernetesConfig, KubernetesHypervisor, KubernetesRuntime};
use capsem_core::hypervisor::VmHandle;
use capsem_core::vm::config::VmConfig;

# async fn run() -> anyhow::Result<()> {
let mut cfg = KubernetesConfig::from_in_cluster_env(
    "ghcr.io/example/capsem-sandbox@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
)?;
cfg.runtime = KubernetesRuntime::GVisor;
// With `allow_cluster_dns = false` (default), use IP-literal HTTPS gateway URLs.
// Set `cfg.allow_cluster_dns = true` only when using cluster Service DNS names with DNS filtering.
// cfg.egress_proxy_url = Some("https://10.96.10.20:8443".to_string());
// cfg.egress_proxy_target_port = Some(18443); // when Service port != container targetPort

let hypervisor = KubernetesHypervisor::new(cfg)?;
// Only `cpu_count`, exact-MiB `ram_bytes`, and optional `serial_log` are used; `kernel_path` is ignored.
let vm_config = VmConfig {
    cpu_count: 2,
    ram_bytes: 2 * 1024 * 1024 * 1024,
    kernel_path: PathBuf::new(),
    initrd_path: None,
    disk_path: None,
    scratch_disk_path: None,
    virtio_fs_shares: Vec::new(),
    kernel_cmdline: String::new(),
    expected_kernel_hash: None,
    expected_initrd_hash: None,
    checkpoint_path: None,
    expected_disk_hash: None,
    machine_identifier_path: None,
    serial_log: None,
};
let (handle, _vsock_rx) = hypervisor.boot_session("session-1", &vm_config, &[]).await?;

let mut serial_rx = handle.serial().subscribe();
if let Ok(Ok(chunk)) = tokio::time::timeout(Duration::from_secs(5), serial_rx.recv()).await {
    let _ = chunk;
}

let quarantine_res = handle.quarantine("policy violation").await;
let stop_res = handle.stop_async().await;
quarantine_res?;
stop_res?;
# Ok(())
# }
```
