# Capsem Kubernetes Backend Architecture (Experimental)

> **Status:** Experimental library-only backend (`capsem_core::hypervisor::kubernetes`).
> It is not wired into `capsem-process`, `capsem-service`, or the `capsem` CLI yet, does
> not implement virtio-vsock or interactive `exec`, and requires live-cluster operator
> setup (including a `NetworkPolicy`-enforcing CNI) for its network boundary to hold.

## Threat Model & Isolation Boundary

Local Capsem runs each AI agent inside a hardware-virtualized micro-VM (Apple Virtualization
Framework on macOS, KVM on Linux) with a read-only `EROFS` rootfs so the agent has no direct
access to host files, host credentials, or raw internet sockets.

Cloud-hosted Kubernetes worker nodes commonly omit `/dev/kvm` and nested hardware
virtualization. The Kubernetes backend provides a layered isolation model without requiring
host CPU virtualization access (when configured with `gvisor`) or with per-Pod hardware
virtualization (when configured with `kata-clh`). All network-isolation controls below are
**conditional on running a `NetworkPolicy`-enforcing CNI plugin** (such as Cilium or Calico).

### Five Defense-in-Depth Layers

1. **User-space kernel / micro-VM boundary (`RuntimeClass`)**:
   - Default **`gvisor`** (`runsc`): intercepts container syscalls in a user-space kernel
     with no `/dev/kvm` requirement. Operators must configure `platform = "systrap"` in each
     node's containerd/`runsc` configuration; Kubernetes `RuntimeClass` cannot enforce it.
   - Optional **`kata-clh`** (`Kata Containers`): hardware-isolated Cloud Hypervisor micro-VM
     per Pod where bare-metal or nested virtualization is available.
   - `KubernetesConfig::validate()` enforces `allowed_runtime_classes` (`gvisor` and `kata-clh`
     by default) and unconditionally rejects standard container runtimes (`runc`, `crun`, `youki`).
2. **Pod Security Standards (`restricted`)**:
   - Non-root UID/GID `65532` with `fsGroupChangePolicy: "OnRootMismatch"`,
     `readOnlyRootFilesystem: true`, `allowPrivilegeEscalation: false`, `privileged: false`,
     `procMount: Default`, `capabilities.drop: ["ALL"]`, `seccompProfile.type: RuntimeDefault`.
   - Zero `hostPath`, `projected`, `secret`, `hostNetwork`, `hostPID`, `hostIPC`, or
     `shareProcessNamespace`; optional `hostUsers: false` via `isolate_user_namespace` on
     clusters with CRI user-namespace support.
   - Size-bounded `emptyDir` mounts for `/workspace` (`<= ephemeral_storage_limit <= 16Gi`)
     and memory-backed `/tmp` (leaving at least `128Mi` of application RAM inside exact
     MiB-aligned `ram_bytes`).
3. **Zero-RBAC Per-Session Identity**:
   - One dedicated `ServiceAccount` per session with `automountServiceAccountToken: false` and no
     `RoleBinding` or `ClusterRoleBinding`, eliminating Kubernetes API token exposure inside the Pod.
   - Collision-resistant per-session resource naming via deterministic 96-bit (24-hex) BLAKE3
     suffixes prevents distinct or normalized session IDs from aliasing onto another session's
     Pod, `ServiceAccount`, or `NetworkPolicy` names.
4. **Default-Deny Networking, Label-Triggered Quarantine & Fail-Closed Teardown**:
   - Each session receives **two** `NetworkPolicy` objects created *before* the Pod:
     - An **unconditional deny-all** policy (`capsem-qtn-*`, `ingress: []`, `egress: []`)
       selecting `capsem.dev/session` alone, so removing or corrupting `capsem.dev/quarantined`
       can never drop a Pod out of isolation (alongside the namespace-wide `podSelector: {}`
       default-deny manifest).
     - A **conditional allow** policy (`capsem-net-*`) selecting `capsem.dev/session` **and**
       `capsem.dev/quarantined: "false"`. It permits TCP egress only to `gateway_pod_selector`
       Pods (default `app.kubernetes.io/part-of: capsem`, `app.kubernetes.io/component: gateway`)
       in `gateway_namespace` on the configured container `targetPort`s (post-DNAT).
   - Direct cluster DNS is disabled by default (`allow_cluster_dns = false`), and gateway URLs
     must be IP-literal `https://` endpoints in that mode. Enabling `allow_cluster_dns = true`
     adds UDP/TCP `53` and `5353` (the standard non-root CoreDNS container `targetPort`, evaluated
     post-DNAT) strictly to `kube-system` Pods matching `k8s-app: kube-dns`.
   - On a `NetworkPolicy`-enforcing CNI, this blocks cloud metadata (`169.254.169.254/32`),
     the Kubernetes API server, peer sandboxes, and arbitrary internet egress once the CNI
     programs the policy (beware brief CNI startup propagation lag and ensure the baseline
     namespace default-deny policy is applied before any Pod starts).
   - Calling `KubernetesPodHandle::quarantine(reason)` merge-patches `capsem.dev/quarantined=true`
     (with a `metadata.uid` check). Because Kubernetes `NetworkPolicy` rules are additive, the
     Pod falls out of the allow policy and remains covered solely by deny-all policies. Note
     that iptables-based CNIs may not evict already-established TCP flows on label updates; pair
     with Cilium conntrack enforcement or immediately call `stop_async()` / `stop()`.
   - During `create_bundle()`, after the Pod is created, best-effort `ownerReferences`
     (`blockOwnerDeletion: false`) pointing at the Pod are patched onto the `ServiceAccount`
     and both `NetworkPolicy` objects so Kubernetes garbage collection reclaims them once the
     Pod is deleted (including if the controller crashed after creation, leaving an external
     reaper or manual cleanup to delete the Pod). If `POST Pod` returns an indeterminate error (timeout, transport error,
     `429`, or `5xx`), rollback quarantines, deletes the allow policy, deletes the Pod, and
     waits for `404` before removing the unconditional deny policy and `ServiceAccount` (if the
     rollback `DELETE Pod` itself immediately returns `404`, the deny policy and `ServiceAccount`
     are retained fail-closed in case the timed-out `POST Pod` lands late).
     If the very first `POST ServiceAccount` itself returns an indeterminate 5xx/timeout, the
     controller does not delete it by name without a UID (avoiding interference with a
     concurrent session's object); such rare leaks are bounded by `count/serviceaccounts`.
   - During `delete_bundle()`, `capsem.dev/quarantined=true` is patched first (aborting on UID
     mismatch so a replacement Pod is never touched), the allow `NetworkPolicy` is removed
     immediately while the unconditional deny policy remains active, the Pod is deleted with
     `DeleteOptions.preconditions.uid`, and `GET Pod` is polled until `404` (or a different UID)
     under a hard outer deadline (`termination_grace_period_secs + 15s`, capped at `60s`). If
     termination does not finish in time, the unconditional deny policy and `ServiceAccount` are
     retained fail-closed.
   - `activeDeadlineSeconds` enforces an execution deadline measured from Pod start; Kubernetes
     terminates the Pod when exceeded, but does not auto-delete bare Pods. Callers remain
     responsible for invoking `stop_async()` / `stop()` (and pruning `Succeeded`/`Failed` Pods
     if the controller restarts).
5. **Supply-Chain, API Transport, Admission & Runtime Telemetry**:
   - `KubernetesConfig::validate()` enforces strict OCI digest pinning (`@sha256:<64 hex>`),
     URL and SSRF guards (blocking link-local/IMDS, unspecified, multicast/broadcast/reserved,
     and IPv4-embedded IPv6 addresses, redirects, ambient proxy variables, non-canonical loopback,
     and non-loopback plaintext `http://`), system/controller namespace separation, and resource
     bounds.
   - `KubeApiClient` configures `rustls` explicitly with `capsem_crypto`'s provider and `ca_pem`
     pinning (no ambient public CA trust unless `allow_public_ca_roots` is enabled), validates
     DNS answers at connect time, rejects oversized structured JSON responses, sanitizes error
     snippets, and rotates projected `ServiceAccount` tokens proactively and on HTTP `401`.
   - `manifests/validating-admission-policy.yaml` (native `admissionregistration.k8s.io/v1`,
     Kubernetes `>= 1.30`, zero CRDs) and `manifests/kyverno-restricted-sandbox.yaml`
     (`policies.kyverno.io/v1`, Kyverno `>= 1.17`) independently enforce Pod (including
     `pods/ephemeralcontainers`), sticky quarantine, immutable `capsem.dev/session`, and
     `NetworkPolicy` invariants with `failurePolicy: Fail`.
   - `manifests/rbac-controller.yaml` scopes the controller to a single namespaced `Role` with
     no `pods/exec`, `pods/attach`, `secrets`, or cluster-scoped access.
   - `manifests/tetragon-sandbox-policy.yaml` (`cilium.io/v1alpha1`) provides optional
     **audit-only (`action: Post`)** host kprobe telemetry across all Pods in `capsem-sandboxes`.

## Runtime I/O, Watch & Log Streaming

All HTTP calls (both async methods and synchronous `Hypervisor` / `VmHandle` trait methods)
execute on a single dedicated single-worker Tokio runtime owned by `KubernetesHypervisor`,
keeping `reqwest`'s pooled connections bound to one live reactor even when callers mix async
`boot_session()` with synchronous `stop()`. `boot_session()` is cancellation-safe: dropping
its future before completion triggers asynchronous cleanup on that runtime once bundle creation
finishes.

Each running `KubernetesPodHandle` launches two cancellable background tasks (stopped on
`stop_async()`, `stop()`, or `Drop`):

- A `watch=true` status watcher (`fieldSelector=metadata.name=...`) that updates the handle's
  monotonic lifecycle state (`VmState`, waiting reason, terminal stop reason) without requiring
  polling. Transient waiting states (`ErrImagePull`, `ImagePullBackOff`, `Unschedulable`) are
  recorded as `waiting_reason` without latching a terminal stop reason.
- A `follow=true&timestamps=true` log pump backed by a resumable, commit-after-write RFC 3339
  timestamp cursor and 64 KiB per-line splitter. Logs continue past 1 MiB without stalling;
  `sync_logs()` performs a bounded one-shot catch-up (up to 1 MiB) sharing the same cursor so
  concurrent reads do not duplicate lines. Because the Kubernetes `/log?sinceTime=` API has
  1-second granularity (no byte-offset parameter) and applies `limitBytes` before client-side
  deduplication, prefer the continuous `follow=true` stream for workloads emitting >1 MiB/s or
  >64 KiB single lines (and note `LogCursor` keeps a bounded 64 KiB same-timestamp window).

```mermaid
flowchart LR
    HOST["Capsem Controller\n(KubernetesHypervisor)"]
    API["Kubernetes API Server\n(TLS 1.2+ CA-pinned + Rotating Bearer)"]
    POD["Ephemeral Sandbox Pod\n(RuntimeClass: gvisor / kata-clh\nPSS restricted, UID 65532)"]
    GW["Capsem Egress & MCP Gateways\n(MITM, DLP, Credential Broker)"]

    HOST -->|"POST/PATCH/DELETE SA, NetPol, Pod\nwatch=true status, follow=true /log"| API
    API --> POD
    POD -->|"Configured gateway targetPorts only\n(requires enforcing CNI; DNS off by default)"| GW
```
