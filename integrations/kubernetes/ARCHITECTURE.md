# Capsem Kubernetes Backend Architecture

## Threat Model & Isolation Boundary

Local Capsem runs each AI agent inside a hardware-virtualized micro-VM (Apple Virtualization
Framework on macOS, KVM on Linux) so the agent has no direct access to host files, host
credentials, or raw internet sockets.

Cloud-hosted Kubernetes worker nodes commonly omit `/dev/kvm` and nested hardware
virtualization. The Kubernetes backend preserves Capsem's isolation guarantees without requiring
host CPU virtualization access by enforcing defense-in-depth across five layers:

1. **User-space kernel / micro-VM boundary (`RuntimeClass`)**:
   - Default **`gvisor`** (`runsc`, `systrap` platform): intercepts container syscalls in a
     memory-safe user-space kernel with zero `/dev/kvm` or bare-metal requirement.
   - Optional **`kata-clh`** (`Kata Containers`): hardware-isolated Cloud Hypervisor micro-VM per
     Pod where bare-metal or nested virtualization is available.
2. **Pod Security Standards (`restricted`)**:
   - Non-root UID/GID `65532`, `readOnlyRootFilesystem: true`, `allowPrivilegeEscalation: false`,
     `procMount: Default`, `capabilities.drop: ["ALL"]`, `seccompProfile.type: RuntimeDefault`.
   - Zero `hostPath`, `projected`, `secret`, `hostNetwork`, `hostPID`, or `hostIPC`; size-bounded
     `emptyDir` mounts for `/workspace` and memory-backed `/tmp`.
3. **Zero-RBAC Per-Session Identity**:
   - One dedicated `ServiceAccount` per session with `automountServiceAccountToken: false` and no
     `RoleBinding` / `ClusterRoleBinding`, eliminating Kubernetes API lateral movement.
   - Collision-free per-session resource naming via BLAKE3 suffixes prevents duplicate or normalized
     session IDs from aliasing onto an active session's Pod or NetworkPolicies.
4. **Default-Deny Networking, Label-Triggered Quarantine & Fail-Closed Teardown**:
   - Every session Pod is paired with a default-deny `NetworkPolicy` allowing egress only to
     gateway Pods (`app.kubernetes.io/component: gateway`) in `gateway_namespace` on the exact TCP
     ports parsed from `egress_proxy_url` and `mcp_gateway_url`. Direct cluster DNS is disabled by
     default (`allow_cluster_dns = false`) to close DNS-tunneling channels, blocking cloud metadata
     (`169.254.169.254/32`), the cluster API, and arbitrary internet egress.
   - Because Kubernetes `NetworkPolicy` rules are additive, the per-session allow policy requires
     `capsem.dev/quarantined: "false"`. Calling `KubernetesPodHandle::quarantine(reason)` patches
     `capsem.dev/quarantined=true`, removing the Pod from the allow policy and leaving it under the
     deny-all quarantine policy (`ingress: []`, `egress: []`). Note that iptables-based CNIs may not
     evict already-established TCP flows on label updates; pair with Cilium policy enforcement or
     immediately call `stop_async()` / `stop()` when terminating compromised sessions.
   - During teardown, `delete_bundle()` quarantines the Pod and deletes the allow `NetworkPolicy`
     first, deletes the Pod, waits for `GET Pod` to confirm `404`, and only then removes the
     quarantine `NetworkPolicy` and `ServiceAccount` (retaining the quarantine policy fail-closed if
     termination times out).
5. **Supply-Chain, Admission & Runtime Enforcement**:
   - `KubernetesConfig::validate()` enforces strict OCI digest pinning (`@sha256:<64 hex>`),
     URL/SSRF guards (blocking link-local/IMDS IPs, redirects, ambient `HTTP_PROXY`, and non-loopback
     plaintext `http://`), and resource bounds.
   - Accompanying Kyverno `ValidatingPolicy` (`policies.kyverno.io/v1beta1`, `failurePolicy: Fail`,
     covering `pods` and `pods/ephemeralcontainers`) and Tetragon `TracingPolicyNamespaced`
     (`cilium.io/v1alpha1`) manifests enforce the same invariants independently at Kubernetes
     admission and kernel runtime.

```mermaid
flowchart LR
    HOST["Capsem Control Plane\n(KubernetesHypervisor)"]
    API["Kubernetes API Server\n(TLS 1.2+ + Bearer Auth)"]
    POD["Ephemeral Sandbox Pod\n(RuntimeClass: gvisor / kata-clh\nPSS restricted, UID 65532)"]
    GW["Capsem Egress & MCP Gateways\n(MITM, DLP, Credential Broker)"]

    HOST -->|"POST SA / NetPol / Pod\nPATCH quarantine label\nGET /log (bounded)"| API
    API --> POD
    POD -->|"Configured gateway ports only\n(default-deny, DNS off by default)"| GW
```
