# Capsem Kubernetes Sandbox Integration

Run Capsem agent sandboxes as hardened, ephemeral Kubernetes Pods using a sandboxed
`RuntimeClass` — **gVisor (`runsc` in `systrap` mode)** by default (requiring zero `/dev/kvm`,
nested virtualization, or host CPU virtualization access on cloud VMs) or **Kata Containers
(`kata-clh`)** on bare-metal nodes.

## Architecture Mapping (Local VM -> Kubernetes)

| Capsem VM Primitive | Kubernetes Backend Equivalent |
|---|---|
| Apple VZ / KVM micro-VM | Ephemeral `Pod` with `runtimeClassName: gvisor` (`runsc` `systrap`) or `kata-clh` |
| Read-only guest rootfs (`squashfs`) | Digest-pinned OCI image (`@sha256:...`) with `readOnlyRootFilesystem: true` |
| Ephemeral scratch disk | Size-limited `emptyDir` (`/workspace`) + memory-backed `emptyDir` (`/tmp`), zero `hostPath` |
| Per-VM identity & isolation | Dedicated per-session `ServiceAccount` (`automountServiceAccountToken: false`, zero RBAC) |
| Host-side MITM / DNS proxy over vsock | Default-deny `NetworkPolicy` permitting only configured Capsem gateway ports (+ opt-in CoreDNS) |
| Immediate VM stop / network kill | Label-triggered quarantine `NetworkPolicy` (`capsem.dev/quarantined: "true"`) + ordered fail-closed Pod teardown |
| Serial console (`SerialConsole`) | Incremental bounded Pod `/log` snapshots (up to 1 MiB) via `KubernetesPodHandle::sync_logs()` |

## Security Baseline Enforced by `capsem-core::hypervisor::kubernetes`

Every Pod synthesized by `synthesize_sandbox_bundle` enforces Pod Security Standards `restricted`:

- `runtimeClassName` pinned (`gvisor` or `kata-clh`, never default `runc`)
- Image pinned by immutable `sha256` digest (`@sha256:<64 hex>`) with strict OCI reference validation
- `runAsNonRoot: true`, `runAsUser: 65532`, `runAsGroup: 65532`, `fsGroup: 65532`
- `readOnlyRootFilesystem: true`, `allowPrivilegeEscalation: false`, `privileged: false`, `procMount: Default`
- `capabilities.drop: ["ALL"]` (no added capabilities), `seccompProfile.type: RuntimeDefault`
- `automountServiceAccountToken: false`, `enableServiceLinks: false`, `hostNetwork/hostPID/hostIPC: false`
- Hard TTL via `activeDeadlineSeconds`, bounded `terminationGracePeriodSeconds` (default `5`), and explicit CPU, memory, and ephemeral-storage limits
- Default-closed DNS egress (`allow_cluster_dns = false`) to eliminate DNS-tunneling exfiltration; gateway egress ports are derived strictly from `egress_proxy_url` and `mcp_gateway_url`
- Fail-closed ordered teardown: quarantines the Pod and deletes the allow `NetworkPolicy` first, deletes the Pod, waits for `GET Pod` to return `404`, and only then removes the quarantine `NetworkPolicy` and `ServiceAccount`

## Prerequisites & Cluster Labeling

- **Gateway Pods** in `gateway_namespace` (default `capsem-system`) must carry the label
  `app.kubernetes.io/component: gateway` so the synthesized per-session `NetworkPolicy` permits
  traffic solely to Capsem gateways on the configured proxy/MCP ports.
- **Kyverno `ValidatingPolicy`** (`manifests/kyverno-restricted-sandbox.yaml`) requires Kyverno >= 1.15
  with `policies.kyverno.io/v1beta1` CRDs installed.
- **Tetragon `TracingPolicyNamespaced`** (`manifests/tetragon-sandbox-policy.yaml`) requires Cilium
  Tetragon with `cilium.io/v1alpha1` CRDs installed.

## Manifests

Apply the baseline manifests under `manifests/` before running `KubernetesHypervisor`:

```bash
kubectl apply -f manifests/namespace.yaml
kubectl apply -f manifests/runtimeclass-gvisor.yaml   # or manifests/runtimeclass-kata.yaml
kubectl apply -f manifests/networkpolicy-default-deny.yaml
kubectl apply -f manifests/kyverno-restricted-sandbox.yaml
kubectl apply -f manifests/tetragon-sandbox-policy.yaml
```

## Rust API Usage

```rust
use capsem_core::hypervisor::kubernetes::{KubernetesConfig, KubernetesHypervisor, KubernetesRuntime};
use capsem_core::hypervisor::Hypervisor;

let mut cfg = KubernetesConfig::from_in_cluster_env(
    "ghcr.io/example/capsem-sandbox@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
)?;
cfg.runtime = KubernetesRuntime::GVisor;
// Optional: enable only if egress_proxy_url uses a cluster Service DNS name rather than a ClusterIP
// and your cluster enforces DNS filtering.
// cfg.allow_cluster_dns = true;
let hypervisor = KubernetesHypervisor::new(cfg)?;
```
