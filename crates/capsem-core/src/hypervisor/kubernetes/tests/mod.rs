mod lifecycle;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde_json::json;

use crate::hypervisor::SerialConsole;
use crate::vm::config::{VirtioFsShare, VmConfig};
use crate::vm::VmState;

use super::{
    parse_k8s_quantity_bytes, pod_phase_to_vm_state, sanitize_pod_name, synthesize_sandbox_bundle, validate_api_url,
    validate_digest_pinned_image, validate_dns_label, validate_dns_subdomain, validate_k8s_label_key,
    validate_k8s_label_value, KubernetesConfig, KubernetesHypervisor, KubernetesRuntime, KubernetesSerialConsole,
    PodToleration, LABEL_QUARANTINED, LABEL_RUNTIME, LABEL_SESSION, SANDBOX_NON_ROOT_UID,
};

pub(super) const SAMPLE_IMAGE: &str =
    "ghcr.io/example/capsem-sandbox@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

pub(super) fn test_vm_config() -> VmConfig {
    VmConfig {
        cpu_count: 2,
        ram_bytes: 2 * 1024 * 1024 * 1024,
        kernel_path: PathBuf::from("/nonexistent/vmlinux"),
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
    }
}

#[test]
fn digest_pinned_image_validation_enforces_strict_oci_grammar() {
    assert!(validate_digest_pinned_image(SAMPLE_IMAGE).is_ok());
    assert!(validate_digest_pinned_image(
        "registry.example.com:5000/org/capsem-sandbox:v1.2.3@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    )
    .is_ok());
    assert!(validate_digest_pinned_image(
        "capsem-sandbox@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    )
    .is_ok());

    for bad in [
        format!(" {SAMPLE_IMAGE}"),
        format!("{SAMPLE_IMAGE}\n"),
        "ghcr.io/example/capsem-sandbox:latest".to_string(),
        "ghcr.io/example/capsem-sandbox@sha256:deadbeef".to_string(),
        "ghcr.io/example/capsem-sandbox@sha256:0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF"
            .to_string(),
        "@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        "ghcr.io/a@b/capsem@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        "ghcr.io/UpperCase/capsem@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        "ghcr.io/example/../capsem@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        "ghcr.io//capsem@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        "registry.example.com:0/capsem@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            .to_string(),
        "[127.0.0.1]:5000/capsem@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        "ghcr.io/example/capsem:@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
    ] {
        assert!(validate_digest_pinned_image(&bad).is_err(), "image must fail: {bad:?}");
    }
}

#[test]
fn api_url_validation_blocks_ssrf_userinfo_traversal_link_local_and_plaintext_hostnames() {
    assert!(validate_api_url("https://kubernetes.default.svc:443").is_ok());
    assert!(validate_api_url("https://[fd00::1]:6443").is_ok());
    assert!(validate_api_url("https://localhost:8443").is_ok());
    assert!(validate_api_url("http://127.0.0.1:18443").is_ok());
    assert!(validate_api_url("http://[::1]:8080").is_ok());

    for bad in [
        "http://localhost:8080",
        "http://10.0.0.5:8080",
        "http://127.0.0.1.evil.example",
        "http://localhost.evil.example",
        "http://127.0.0.1@evil.example",
        "http://localhost@evil.example",
        "http://[::1]@evil.example",
        "https://@kubernetes.default.svc",
        "https://user:pass@kubernetes.default.svc",
        "https://169.254.169.254/latest/meta-data",
        "https://[fd00:ec2::254]/latest/meta-data",
        "https://[fe80::1]:6443",
        "https://[::ffff:169.254.169.254]:443",
        "https://0.0.0.0:6443",
        "https://[::]:6443",
        "https://kubernetes.default.svc:0",
        "https://kubernetes.default.svc?token=leak",
        "https://kubernetes.default.svc#frag",
        "https://kubernetes.default.svc/api/../secrets",
        "https://kubernetes.default.svc/api/%2e%2e/secrets",
        "https://kubernetes.default.svc/api/%5csecrets",
        "https:///no-host",
        "http:///127.0.0.1",
        "https://\\evil.example",
        "http://127.0.0.1\\@evil.example",
        "https://kubernetes.default.svc\r\nX-Injected: 1",
        " https://kubernetes.default.svc",
        "ftp://kubernetes.default.svc",
    ] {
        assert!(validate_api_url(bad).is_err(), "URL must be rejected: {bad:?}");
    }
}

#[test]
fn dns_label_quantities_labels_tolerations_and_config_invariants() {
    assert!(validate_dns_label("capsem-sandboxes", "namespace").is_ok());
    assert!(validate_dns_label("Capsem", "namespace").is_err());
    assert!(validate_dns_label("-bad", "namespace").is_err());
    assert!(validate_dns_subdomain("gvisor", "runtime").is_ok());
    assert!(validate_dns_subdomain("kata.clh", "runtime").is_ok());
    assert!(validate_k8s_label_key("example.com/team_name", "label").is_ok());
    assert!(validate_k8s_label_key("bad/prefix/extra", "label").is_err());
    assert!(validate_k8s_label_value("valid-value_1.0", "label").is_ok());
    assert!(validate_k8s_label_value("-bad", "label").is_err());

    assert_eq!(parse_k8s_quantity_bytes("256Mi", "q").unwrap(), 256 * 1024 * 1024);
    assert_eq!(parse_k8s_quantity_bytes("2Gi", "q").unwrap(), 2 * 1024 * 1024 * 1024);
    assert_eq!(parse_k8s_quantity_bytes("500M", "q").unwrap(), 500_000_000);
    for bad_qty in ["", "0Mi", "-1Gi", "1.5Gi", "2GB", "999999999999Ti", " 2Gi"] {
        assert!(
            parse_k8s_quantity_bytes(bad_qty, "q").is_err(),
            "must fail: {bad_qty:?}"
        );
    }

    // GVisor serializes as "gvisor" (not "g-visor") and round-trips cleanly.
    let serialized = serde_json::to_string(&KubernetesRuntime::GVisor).unwrap();
    assert_eq!(serialized, "\"gvisor\"");
    assert_eq!(
        serde_json::from_str::<KubernetesRuntime>("\"gvisor\"").unwrap(),
        KubernetesRuntime::GVisor
    );

    // Distinct sandbox vs gateway namespaces.
    let mut same_ns = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    same_ns.gateway_namespace = same_ns.namespace.clone();
    assert!(same_ns.validate().is_err());

    // Invalid imagePullPolicy.
    let mut bad_pull = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    bad_pull.image_pull_policy = "Sometimes".to_string();
    assert!(bad_pull.validate().is_err());

    // ca_pem rejected on plaintext http://.
    let mut http_with_ca = KubernetesConfig::new("http://127.0.0.1:6443", SAMPLE_IMAGE);
    http_with_ca.ca_pem = Some(b"-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----".to_vec());
    assert!(http_with_ca.validate().is_err());

    // Header-injection / control chars in bearer token rejected.
    let mut bad_tok = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    bad_tok.set_service_account_token("tok\r\nX-Evil: 1");
    assert!(bad_tok.validate().is_err());

    // Reserved capsem.dev/ extra_labels rejected.
    let mut bad_extra = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    bad_extra
        .extra_labels
        .insert(LABEL_QUARANTINED.to_string(), "false".to_string());
    assert!(bad_extra.validate().is_err());

    // Exists toleration with value rejected.
    let mut bad_tol = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    bad_tol.tolerations.push(PodToleration {
        key: "capsem.dev/sandbox".to_string(),
        operator: "Exists".to_string(),
        value: Some("invalid".to_string()),
        effect: "NoSchedule".to_string(),
    });
    assert!(bad_tol.validate().is_err());

    // Ephemeral storage limit below 256Mi request rejected.
    let mut small_eph = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    small_eph.ephemeral_storage_limit = "128Mi".to_string();
    assert!(small_eph.validate().is_err());

    // Excessive termination grace period rejected.
    let mut long_grace = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    long_grace.termination_grace_period_secs = 60;
    assert!(long_grace.validate().is_err());
}

#[test]
fn sanitize_pod_name_prevents_lossy_and_truncation_collisions() {
    let a = sanitize_pod_name("capsem-sbx", "sess_1").unwrap();
    let b = sanitize_pod_name("capsem-sbx", "sess-1").unwrap();
    let c = sanitize_pod_name("capsem-sbx", "Sess.1").unwrap();
    assert_ne!(a, b);
    assert_ne!(a, c);
    assert_ne!(b, c);
    assert_eq!(a, sanitize_pod_name("capsem-sbx", "sess_1").unwrap());

    let long_prefix = "a".repeat(70);
    let long_1 = sanitize_pod_name("capsem-sbx", &format!("{long_prefix}-1")).unwrap();
    let long_2 = sanitize_pod_name("capsem-sbx", &format!("{long_prefix}-2")).unwrap();
    assert_ne!(long_1, long_2);
    assert!(long_1.len() <= 63);
    assert!(long_2.len() <= 63);
}

#[test]
fn config_debug_redacts_bearer_token() {
    let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    cfg.set_service_account_token("eyJhbGciOiJSUzI1NiJ9.super-secret-token");
    let rendered = format!("{cfg:?}");
    assert!(!rendered.contains("super-secret-token"));
    assert!(rendered.contains("<redacted>"));
}

#[test]
fn invalid_ca_pem_fails_closed_at_client_construction() {
    let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    cfg.ca_pem = Some(b"not-a-valid-pem-certificate".to_vec());
    assert!(KubernetesHypervisor::new(cfg).is_err());
}

#[test]
fn in_cluster_service_account_loader_enforces_bounds_host_validation_and_default_namespace() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("token"), "  sa-jwt-token\n").unwrap();
    fs::write(
        dir.path().join("ca.crt"),
        "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    // Controller's own namespace file must NOT be inherited as the sandbox namespace.
    fs::write(dir.path().join("namespace"), "capsem-system\n").unwrap();

    let env_v4 = BTreeMap::from([
        ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
        ("KUBERNETES_SERVICE_PORT", "   "),
        ("CAPSEM_K8S_NAMESPACE", ""),
        ("CAPSEM_K8S_EGRESS_PROXY", "  "),
        ("CAPSEM_K8S_RUNTIME_CLASS", "kata"),
        ("CAPSEM_K8S_ALLOW_CLUSTER_DNS", "true"),
    ]);
    let cfg = KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
        env_v4.get(k).map(|v| (*v).to_string())
    })
    .unwrap();
    assert_eq!(cfg.api_server, "https://10.96.0.1:443");
    assert_eq!(cfg.namespace, "capsem-sandboxes");
    assert_eq!(cfg.runtime, KubernetesRuntime::Kata);
    assert!(cfg.allow_cluster_dns);
    assert!(cfg.egress_proxy_url.is_none());
    assert_eq!(
        cfg.service_account_token.as_deref().map(String::as_str),
        Some("sa-jwt-token")
    );

    // IPv6 host is bracketed cleanly.
    let env_v6 = BTreeMap::from([
        ("KUBERNETES_SERVICE_HOST", "fd00::1"),
        ("KUBERNETES_SERVICE_PORT", "6443"),
        ("CAPSEM_K8S_EGRESS_PROXY", "https://capsem-gw.capsem-system.svc:8443"),
    ]);
    let cfg_v6 = KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
        env_v6.get(k).map(|v| (*v).to_string())
    })
    .unwrap();
    assert_eq!(cfg_v6.api_server, "https://[fd00::1]:6443");
    assert!(!cfg_v6.allow_cluster_dns);

    // Malformed / SSRF KUBERNETES_SERVICE_HOST values fail closed.
    for bad_host in [
        "evil.com/path",
        "user@kubernetes.default.svc",
        "169.254.169.254",
        "fe80::1",
    ] {
        let env_bad = BTreeMap::from([("KUBERNETES_SERVICE_HOST", bad_host)]);
        assert!(
            KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
                env_bad.get(k).map(|v| (*v).to_string())
            })
            .is_err(),
            "host must fail: {bad_host:?}"
        );
    }

    // Oversized token file (> 64 KiB) fails closed.
    fs::write(dir.path().join("token"), "a".repeat(70 * 1024)).unwrap();
    assert!(
        KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
            env_v4.get(k).map(|v| (*v).to_string())
        })
        .is_err()
    );
    fs::write(dir.path().join("token"), "sa-jwt-token\n").unwrap();

    // Empty CA file fails closed.
    fs::write(dir.path().join("ca.crt"), "").unwrap();
    assert!(
        KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
            env_v4.get(k).map(|v| (*v).to_string())
        })
        .is_err()
    );
}

#[test]
fn synthesized_pod_enforces_restricted_pss_derived_gateway_ports_and_default_closed_dns() {
    let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    cfg.egress_proxy_url = Some("https://capsem-gateway.capsem-system.svc.cluster.local".to_string());
    cfg.mcp_gateway_url = Some("https://capsem-mcp.capsem-system.svc.cluster.local:8444".to_string());
    cfg.node_selector = BTreeMap::from([("capsem.dev/sandbox-pool".to_string(), "true".to_string())]);
    cfg.tolerations = vec![PodToleration {
        key: "capsem.dev/sandbox".to_string(),
        operator: "Equal".to_string(),
        value: Some("true".to_string()),
        effect: "NoSchedule".to_string(),
    }];

    let bundle = synthesize_sandbox_bundle(&cfg, "sess-42", &test_vm_config(), &[5000, 5002]).unwrap();
    let pod = &bundle.pod;

    assert_eq!(pod["spec"]["runtimeClassName"], "gvisor");
    assert_eq!(pod["spec"]["automountServiceAccountToken"], false);
    assert_eq!(pod["spec"]["enableServiceLinks"], false);
    assert_eq!(pod["spec"]["shareProcessNamespace"], false);
    assert_eq!(pod["spec"]["hostNetwork"], false);
    assert_eq!(pod["spec"]["hostPID"], false);
    assert_eq!(pod["spec"]["hostIPC"], false);
    assert_eq!(pod["spec"]["restartPolicy"], "Never");
    assert_eq!(pod["spec"]["activeDeadlineSeconds"], 3600);
    assert_eq!(pod["spec"]["terminationGracePeriodSeconds"], 5);
    assert_eq!(pod["metadata"]["labels"][LABEL_RUNTIME], "gvisor");
    assert_eq!(pod["metadata"]["labels"][LABEL_QUARANTINED], "false");
    assert_eq!(pod["metadata"]["annotations"]["capsem.dev/vsock-ports"], "5000,5002");

    let c = &pod["spec"]["containers"][0];
    assert_eq!(c["image"], SAMPLE_IMAGE);
    assert_eq!(c["stdin"], false);
    assert_eq!(c["tty"], false);
    assert_eq!(c["resources"]["limits"]["cpu"], "2000m");
    assert_eq!(c["resources"]["limits"]["memory"], "2048Mi");
    assert_eq!(c["securityContext"]["runAsNonRoot"], true);
    assert_eq!(c["securityContext"]["runAsUser"], SANDBOX_NON_ROOT_UID);
    assert_eq!(c["securityContext"]["readOnlyRootFilesystem"], true);
    assert_eq!(c["securityContext"]["allowPrivilegeEscalation"], false);
    assert_eq!(c["securityContext"]["privileged"], false);
    assert_eq!(c["securityContext"]["procMount"], "Default");
    assert_eq!(c["securityContext"]["capabilities"]["drop"], json!(["ALL"]));
    assert_eq!(c["securityContext"]["seccompProfile"]["type"], "RuntimeDefault");

    // Zero hostPath volumes anywhere in the Pod spec.
    for vol in pod["spec"]["volumes"].as_array().unwrap() {
        assert!(vol.get("hostPath").is_none());
        assert!(vol.get("emptyDir").is_some());
    }

    // By default allow_cluster_dns == false, so ONLY the gateway egress rule is emitted with
    // exact ports derived from egress_proxy_url (implicit 443) and mcp_gateway_url (8444).
    assert_eq!(
        bundle.network_policy["spec"]["podSelector"]["matchLabels"][LABEL_SESSION],
        pod["metadata"]["labels"][LABEL_SESSION]
    );
    assert_eq!(
        bundle.network_policy["spec"]["podSelector"]["matchLabels"][LABEL_QUARANTINED],
        "false"
    );
    let egress = bundle.network_policy["spec"]["egress"].as_array().unwrap();
    assert_eq!(egress.len(), 1);
    assert_eq!(
        egress[0]["to"][0]["podSelector"]["matchLabels"]["app.kubernetes.io/component"],
        "gateway"
    );
    assert_eq!(
        egress[0]["ports"],
        json!([
            { "protocol": "TCP", "port": 443 },
            { "protocol": "TCP", "port": 8444 }
        ])
    );

    // Enabling allow_cluster_dns adds CoreDNS egress alongside gateway egress.
    cfg.allow_cluster_dns = true;
    let bundle_dns = synthesize_sandbox_bundle(&cfg, "sess-42", &test_vm_config(), &[]).unwrap();
    assert_eq!(bundle_dns.network_policy["spec"]["egress"].as_array().unwrap().len(), 2);

    // With no gateway URLs and allow_cluster_dns == false, egress is strictly empty (deny all).
    let bare = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    let bare_bundle = synthesize_sandbox_bundle(&bare, "sess-bare", &test_vm_config(), &[]).unwrap();
    assert_eq!(bare_bundle.network_policy["spec"]["egress"], json!([]));

    // Custom >63-char RuntimeClass keeps full spec.runtimeClassName + annotation while using a
    // valid <=63-char LABEL_RUNTIME value.
    let mut long_rt = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    let custom_rc = format!("{}.example.com", "r".repeat(58));
    long_rt.runtime = KubernetesRuntime::Custom(custom_rc.clone());
    let rt_bundle = synthesize_sandbox_bundle(&long_rt, "sess-rt", &test_vm_config(), &[]).unwrap();
    assert_eq!(rt_bundle.pod["spec"]["runtimeClassName"], custom_rc);
    assert_eq!(
        rt_bundle.pod["metadata"]["annotations"]["capsem.dev/runtime-class"],
        custom_rc
    );
    let label_val = rt_bundle.pod["metadata"]["labels"][LABEL_RUNTIME].as_str().unwrap();
    assert!(label_val.len() <= 63);
    assert!(validate_k8s_label_value(label_val, LABEL_RUNTIME).is_ok());
}

#[test]
fn synthesized_pod_rejects_unsupported_vm_config_and_resource_bounds() {
    let cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);

    let mut with_share = test_vm_config();
    with_share.virtio_fs_shares.push(VirtioFsShare {
        tag: "workspace".to_string(),
        host_path: PathBuf::from("/tmp"),
        read_only: true,
        metadata_authority: None,
    });
    assert!(synthesize_sandbox_bundle(&cfg, "s1", &with_share, &[]).is_err());

    let mut with_ckpt = test_vm_config();
    with_ckpt.checkpoint_path = Some(PathBuf::from("/tmp/ckpt"));
    assert!(synthesize_sandbox_bundle(&cfg, "s2", &with_ckpt, &[]).is_err());

    let mut too_many_cpus = test_vm_config();
    too_many_cpus.cpu_count = 16;
    assert!(synthesize_sandbox_bundle(&cfg, "s3", &too_many_cpus, &[]).is_err());

    let mut too_much_ram = test_vm_config();
    too_much_ram.ram_bytes = 32 * 1024 * 1024 * 1024;
    assert!(synthesize_sandbox_bundle(&cfg, "s4", &too_much_ram, &[]).is_err());
}

#[test]
fn kata_runtime_and_pod_phase_mapping() {
    let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    cfg.runtime = KubernetesRuntime::Kata;
    let bundle = synthesize_sandbox_bundle(&cfg, "kata-1", &test_vm_config(), &[]).unwrap();
    assert_eq!(bundle.pod["spec"]["runtimeClassName"], "kata-clh");

    assert_eq!(pod_phase_to_vm_state("Pending"), VmState::Booting);
    assert_eq!(pod_phase_to_vm_state("Running"), VmState::Running);
    assert_eq!(pod_phase_to_vm_state("Succeeded"), VmState::Stopped);
    assert_eq!(pod_phase_to_vm_state("Failed"), VmState::Error);
    assert_eq!(pod_phase_to_vm_state("SomethingElse"), VmState::Unknown);
}

#[tokio::test]
async fn serial_console_mirrors_log_flushes_immediately_ignores_empty_and_closes_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("serial.log");
    let writer = capsem_foundation::telemetry::CappedLogWriter::open(&log_path, 4096)
        .unwrap()
        .shared();
    let console = KubernetesSerialConsole::new(Some(writer)).unwrap();
    assert!(console.input_fd() >= 0);

    let mut sub = console.subscribe();
    console.push_chunk(b"");
    console.push_chunk(b"boot-line-1\n");
    assert_eq!(sub.recv().await.unwrap(), b"boot-line-1\n");
    // Durable log is flushed immediately on push_chunk without needing explicit flush().
    assert_eq!(fs::read(&log_path).unwrap(), b"boot-line-1\n");

    drop(console);
    assert!(matches!(
        sub.recv().await,
        Err(tokio::sync::broadcast::error::RecvError::Closed)
    ));
}
