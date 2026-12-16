"""Citadel guard: Kubernetes sandbox manifests keep their hardening invariants.

The reference manifests under `integrations/kubernetes/manifests/` ship alongside
the experimental `capsem_core::hypervisor::kubernetes` backend. Because CI has no
live Kubernetes cluster, this fast contract test catches drift between the
manifests, admission policies, RBAC, Tetragon rules, and `synthesize_sandbox_bundle`.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import yaml

PROJECT_ROOT = Path(__file__).resolve().parents[2]
MANIFEST_DIR = PROJECT_ROOT / "integrations" / "kubernetes" / "manifests"

KUBERNETES_MANIFEST_RATIONALE = """\
Reference Kubernetes manifests define the cluster-side security boundary around
Capsem sandbox Pods: Pod Security Standards `restricted`, quotas matching the
Rust backend's bounds, single default-deny NetworkPolicy, least-privilege
namespaced controller RBAC, fail-closed admission policies (native K8s >= 1.30
ValidatingAdmissionPolicy and Kyverno >= 1.17 ValidatingPolicy), and audit-only
Tetragon telemetry (never blindly applying Sigkill to sys_ptrace or sys_mount,
which gVisor `runsc` uses during bootstrap).
"""

FORBIDDEN_RBAC_RESOURCES = frozenset(
    {
        "*",
        "pods/exec",
        "pods/attach",
        "pods/portforward",
        "secrets",
        "roles",
        "rolebindings",
        "clusterroles",
        "clusterrolebindings",
        "serviceaccounts/token",
        "nodes",
    }
)

REQUIRED_ADMISSION_TOKENS = (
    "app.kubernetes.io/component",
    "emptyDir",
    "sizeLimit",
    "capsem.dev/quarantined",
    "capsem.dev/session",
    "runAsNonRoot",
    "readOnlyRootFilesystem",
    "@sha256:[0-9a-f]{64}",
)

REQUIRED_TETRAGON_KPROBES = frozenset(
    {
        "sys_ptrace",
        "sys_mount",
        "sys_fsopen",
        "sys_fsmount",
        "sys_move_mount",
        "sys_open_tree",
        "sys_mount_setattr",
        "sys_process_vm_readv",
        "sys_process_vm_writev",
        "sys_pidfd_getfd",
    }
)


def _load_docs(filename: str) -> list[dict[str, Any]]:
    path = MANIFEST_DIR / filename
    raw = path.read_text(encoding="utf-8")
    docs = [doc for doc in yaml.safe_load_all(raw) if doc is not None]
    assert docs, f"{filename} produced no YAML documents\n{KUBERNETES_MANIFEST_RATIONALE}"
    for doc in docs:
        assert isinstance(doc, dict), (
            f"{filename} contains non-mapping YAML document\n{KUBERNETES_MANIFEST_RATIONALE}"
        )
    return docs


def test_namespace_quota_and_limit_range_match_backend_bounds() -> None:
    by_kind = {doc["kind"]: doc for doc in _load_docs("namespace.yaml")}
    assert {"Namespace", "ResourceQuota", "LimitRange"} <= by_kind.keys(), (
        KUBERNETES_MANIFEST_RATIONALE
    )

    labels = by_kind["Namespace"]["metadata"]["labels"]
    for key in (
        "pod-security.kubernetes.io/enforce",
        "pod-security.kubernetes.io/audit",
        "pod-security.kubernetes.io/warn",
    ):
        assert labels.get(key) == "restricted", (
            f"{key} must be restricted\n{KUBERNETES_MANIFEST_RATIONALE}"
        )

    hard = by_kind["ResourceQuota"]["spec"]["hard"]
    for required_key in (
        "requests.ephemeral-storage",
        "limits.ephemeral-storage",
        "count/serviceaccounts",
        "count/networkpolicies.networking.k8s.io",
    ):
        assert required_key in hard, (
            f"ResourceQuota missing {required_key}\n{KUBERNETES_MANIFEST_RATIONALE}"
        )

    container_limits = next(
        item for item in by_kind["LimitRange"]["spec"]["limits"] if item["type"] == "Container"
    )
    assert container_limits["max"] == {"cpu": "8", "memory": "16Gi", "ephemeral-storage": "16Gi"}, (
        KUBERNETES_MANIFEST_RATIONALE
    )


def test_default_deny_networkpolicy_is_single_and_unconditional() -> None:
    docs = _load_docs("networkpolicy-default-deny.yaml")
    assert len(docs) == 1, (
        f"expected single unconditional default-deny NetworkPolicy\n{KUBERNETES_MANIFEST_RATIONALE}"
    )
    spec = docs[0]["spec"]
    assert spec["podSelector"] == {}, KUBERNETES_MANIFEST_RATIONALE
    assert set(spec["policyTypes"]) == {"Ingress", "Egress"}, KUBERNETES_MANIFEST_RATIONALE
    assert spec["ingress"] == [] and spec["egress"] == [], KUBERNETES_MANIFEST_RATIONALE


def test_controller_rbac_is_namespaced_and_least_privilege() -> None:
    docs = _load_docs("rbac-controller.yaml")
    kinds = {doc["kind"] for doc in docs}
    assert kinds == {"Role", "RoleBinding"}, (
        f"RBAC must be namespaced only\n{KUBERNETES_MANIFEST_RATIONALE}"
    )

    role = next(doc for doc in docs if doc["kind"] == "Role")
    assert role["metadata"]["namespace"] == "capsem-sandboxes", KUBERNETES_MANIFEST_RATIONALE
    actual_rules: dict[tuple[str, str], set[str]] = {}
    for rule in role["rules"]:
        for field in ("apiGroups", "resources", "verbs"):
            assert "*" not in rule[field], (
                f"wildcard forbidden in RBAC {field}\n{KUBERNETES_MANIFEST_RATIONALE}"
            )
        bad = FORBIDDEN_RBAC_RESOURCES.intersection(rule["resources"])
        assert not bad, f"forbidden RBAC resources: {sorted(bad)}\n{KUBERNETES_MANIFEST_RATIONALE}"
        for group in rule["apiGroups"]:
            for resource in rule["resources"]:
                actual_rules.setdefault((group, resource), set()).update(rule["verbs"])
    assert actual_rules == {
        ("", "serviceaccounts"): {"create", "patch", "delete"},
        ("networking.k8s.io", "networkpolicies"): {"create", "patch", "delete"},
        ("", "pods"): {"create", "get", "list", "watch", "patch", "delete"},
        ("", "pods/log"): {"get"},
    }, KUBERNETES_MANIFEST_RATIONALE
    rbs = [doc for doc in docs if doc["kind"] == "RoleBinding"]
    assert len(rbs) == 1 and rbs[0]["metadata"]["namespace"] == "capsem-sandboxes"
    assert rbs[0]["roleRef"] == {"apiGroup": "rbac.authorization.k8s.io", "kind": "Role", "name": "capsem-sandbox-controller"}
    assert rbs[0]["subjects"] == [{"kind": "ServiceAccount", "name": "capsem-controller", "namespace": "capsem-system"}]


def test_admission_policies_are_fail_closed_and_in_parity() -> None:
    kyverno_docs = _load_docs("kyverno-restricted-sandbox.yaml")
    vap_docs = _load_docs("validating-admission-policy.yaml")

    assert [d["apiVersion"] for d in kyverno_docs] == ["policies.kyverno.io/v1"] * 2, (
        KUBERNETES_MANIFEST_RATIONALE
    )
    vap_policies = [d for d in vap_docs if d["kind"] == "ValidatingAdmissionPolicy"]
    vap_bindings = [d for d in vap_docs if d["kind"] == "ValidatingAdmissionPolicyBinding"]
    assert len(vap_policies) == 2 and len(vap_bindings) == 2, KUBERNETES_MANIFEST_RATIONALE
    assert all(d["apiVersion"] == "admissionregistration.k8s.io/v1" for d in vap_docs), (
        KUBERNETES_MANIFEST_RATIONALE
    )

    for group in (kyverno_docs, vap_policies):
        resources: set[str] = set()
        combined_expr = []
        for doc in group:
            assert doc["spec"]["failurePolicy"] == "Fail", KUBERNETES_MANIFEST_RATIONALE
            for rule in doc["spec"]["matchConstraints"]["resourceRules"]:
                resources.update(rule["resources"])
            combined_expr.extend(v["expression"] for v in doc["spec"]["validations"])
        assert {"pods", "pods/ephemeralcontainers", "networkpolicies"} <= resources, (
            KUBERNETES_MANIFEST_RATIONALE
        )
        joined = "\n".join(combined_expr)
        assert "v.local" not in joined, (
            f"v.local is not a Pod VolumeSource field\n{KUBERNETES_MANIFEST_RATIONALE}"
        )
        for token in REQUIRED_ADMISSION_TOKENS:
            assert token in joined, (
                f"admission policy missing {token!r}\n{KUBERNETES_MANIFEST_RATIONALE}"
            )

    assert all(d["spec"]["validationActions"] == ["Deny"] for d in kyverno_docs), (
        KUBERNETES_MANIFEST_RATIONALE
    )
    policy_names = {d["metadata"]["name"] for d in vap_policies}
    assert {b["spec"]["policyName"] for b in vap_bindings} == policy_names, (
        KUBERNETES_MANIFEST_RATIONALE
    )
    for binding in vap_bindings:
        assert binding["spec"]["validationActions"] == ["Deny"], KUBERNETES_MANIFEST_RATIONALE
        assert binding["spec"]["matchResources"]["namespaceSelector"]["matchLabels"] == {
            "kubernetes.io/metadata.name": "capsem-sandboxes"
        }, KUBERNETES_MANIFEST_RATIONALE

    kyverno_vars = {d["metadata"]["name"]: d["spec"].get("variables", []) for d in kyverno_docs}
    vap_vars = {d["metadata"]["name"]: d["spec"].get("variables", []) for d in vap_policies}
    assert kyverno_vars == vap_vars, (
        f"Kyverno and VAP CEL variables diverged\n{KUBERNETES_MANIFEST_RATIONALE}"
    )

    kyverno_exprs = {
        d["metadata"]["name"]: [v["expression"] for v in d["spec"]["validations"]]
        for d in kyverno_docs
    }
    vap_exprs = {
        d["metadata"]["name"]: [v["expression"] for v in d["spec"]["validations"]]
        for d in vap_policies
    }
    assert kyverno_exprs == vap_exprs, (
        f"Kyverno and VAP CEL rules diverged\n{KUBERNETES_MANIFEST_RATIONALE}"
    )


def test_tetragon_policy_is_audit_only_and_covers_all_namespace_pods() -> None:
    docs = _load_docs("tetragon-sandbox-policy.yaml")
    assert len(docs) == 1, KUBERNETES_MANIFEST_RATIONALE
    doc = docs[0]
    assert doc["kind"] == "TracingPolicyNamespaced", KUBERNETES_MANIFEST_RATIONALE
    assert doc["spec"]["podSelector"] == {}, KUBERNETES_MANIFEST_RATIONALE

    calls: set[str] = set()
    for kprobe in doc["spec"]["kprobes"]:
        calls.add(kprobe["call"])
        if kprobe["call"] == "sys_ptrace":
            assert kprobe["args"][0]["type"] == "int64", KUBERNETES_MANIFEST_RATIONALE
        for selector in kprobe.get("selectors", []):
            for ns_match in selector.get("matchNamespaces", []):
                assert not (
                    ns_match.get("operator") == "NotIn" and "host_ns" in ns_match.get("values", [])
                ), (
                    f"host_ns exclusion forbidden on {kprobe['call']}\n{KUBERNETES_MANIFEST_RATIONALE}"
                )
            for action in selector.get("matchActions", []):
                assert action["action"] == "Post", (
                    f"expected audit-only Post on {kprobe['call']}\n{KUBERNETES_MANIFEST_RATIONALE}"
                )
    assert calls >= REQUIRED_TETRAGON_KPROBES, (
        f"missing Tetragon kprobes: {sorted(REQUIRED_TETRAGON_KPROBES - calls)}\n{KUBERNETES_MANIFEST_RATIONALE}"
    )


def test_example_sandbox_pod_matches_synthesized_baseline() -> None:
    by_kind = {doc["kind"]: doc for doc in _load_docs("example-sandbox-pod.yaml")}
    pod = by_kind["Pod"]
    labels = pod["metadata"]["labels"]
    assert labels["app.kubernetes.io/part-of"] == "capsem", KUBERNETES_MANIFEST_RATIONALE
    assert labels["app.kubernetes.io/managed-by"] == "capsem", KUBERNETES_MANIFEST_RATIONALE
    assert labels["app.kubernetes.io/component"] == "sandbox", KUBERNETES_MANIFEST_RATIONALE
    assert labels["capsem.dev/quarantined"] == "false", KUBERNETES_MANIFEST_RATIONALE

    spec = pod["spec"]
    for flag in (
        "automountServiceAccountToken",
        "enableServiceLinks",
        "shareProcessNamespace",
        "hostNetwork",
        "hostPID",
        "hostIPC",
    ):
        assert spec[flag] is False, (
            f"example Pod {flag} must be false\n{KUBERNETES_MANIFEST_RATIONALE}"
        )
    assert spec["securityContext"]["fsGroupChangePolicy"] == "OnRootMismatch", (
        KUBERNETES_MANIFEST_RATIONALE
    )
    assert spec["securityContext"]["runAsNonRoot"] is True, KUBERNETES_MANIFEST_RATIONALE

    volumes = {vol["name"]: vol for vol in spec["volumes"]}
    assert all(set(vol.keys()) == {"name", "emptyDir"} for vol in volumes.values()), (
        KUBERNETES_MANIFEST_RATIONALE
    )
    assert volumes["tmp"]["emptyDir"]["sizeLimit"] == "128Mi", KUBERNETES_MANIFEST_RATIONALE

    container = spec["containers"][0]
    assert container["resources"] == {
        "requests": {"cpu": "500m", "memory": "1024Mi", "ephemeral-storage": "256Mi"},
        "limits": {"cpu": "2000m", "memory": "2048Mi", "ephemeral-storage": "4Gi"},
    }, KUBERNETES_MANIFEST_RATIONALE
    container_sc = container["securityContext"]
    assert container_sc["runAsNonRoot"] is True and container_sc["readOnlyRootFilesystem"] is True
    assert container_sc["allowPrivilegeEscalation"] is False and container_sc["privileged"] is False
    assert container_sc["procMount"] == "Default" and container_sc["capabilities"]["drop"] == [
        "ALL"
    ]
