mod lifecycle;
mod runtime_and_tls;
mod streaming;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use serde_json::json;

use crate::hypervisor::SerialConsole;
use crate::vm::config::{VirtioFsShare, VmConfig};
use crate::vm::VmState;

use super::logs::{BoundedLineSplitter, LogCursor, MAX_LOG_LINE_BYTES};
use super::status::{
    classify_pod_status, decode_pod_list, decode_pod_status, decode_watch_event, sanitize_error_snippet,
    PodObservation, WatchEventObject, MAX_ERROR_SNIPPET_BYTES,
};
use super::{
    parse_k8s_quantity_bytes, pod_phase_to_vm_state, sanitize_pod_name, synthesize_sandbox_bundle, validate_api_url,
    validate_digest_pinned_image, validate_dns_label, validate_dns_subdomain, validate_gateway_url,
    validate_k8s_label_key, validate_k8s_label_value, validate_session_id, KubernetesConfig, KubernetesHypervisor,
    KubernetesRuntime, KubernetesSerialConsole, PodToleration, LABEL_QUARANTINED, LABEL_RUNTIME, LABEL_SESSION,
    SANDBOX_NON_ROOT_UID,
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
        "ghcr.io/example/a..b@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        "ghcr.io/example/a___b@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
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
fn api_url_validation_blocks_ssrf_userinfo_traversal_imds_expansion_and_noncanonical_http() {
    assert!(validate_api_url("https://kubernetes.default.svc:443").is_ok());
    assert!(validate_api_url("https://10.96.0.1:443").is_ok());
    assert!(validate_api_url("https://[fd00::1]:6443").is_ok());
    assert!(validate_api_url("https://localhost:8443").is_ok());
    assert!(validate_api_url("https://[::1]:6443").is_ok());
    assert!(validate_api_url("http://127.0.0.1:18443").is_ok());
    assert!(validate_api_url("http://[::1]:8080").is_ok());

    for bad in [
        "http://localhost:8080",
        "http://0x7f000001:8080",
        "http://127.1:8080",
        "http://127.0.0.2:8080",
        "http://[::ffff:127.0.0.1]:8080",
        "http://10.0.0.5:8080",
        "http://127.0.0.1.evil.example",
        "http://localhost.evil.example",
        "http://127.0.0.1@evil.example",
        "http://localhost@evil.example",
        "http://[::1]@evil.example",
        "https://@kubernetes.default.svc",
        "https://user:pass@kubernetes.default.svc",
        "https://169.254.169.254/latest/meta-data",
        "https://100.100.100.200/latest/meta-data",
        "https://192.0.0.192/latest/meta-data",
        "https://168.63.129.16/machine",
        "https://metadata.google.internal/computeMetadata/v1",
        "https://metadata.goog/computeMetadata/v1",
        "https://[fd00:ec2::254]/latest/meta-data",
        "https://[fe80::1]:6443",
        "https://[::ffff:169.254.169.254]:443",
        "https://[::169.254.169.254]:443",
        "https://[2002:a9fe:a9fe::]:443",
        "https://[64:ff9b::169.254.169.254]:443",
        "https://[64:ff9b:1::169.254.169.254]:443",
        "https://0.0.0.0:6443",
        "https://0.1.2.3:6443",
        "https://224.0.0.1:6443",
        "https://255.255.255.255:6443",
        "https://[ff02::1]:6443",
        "https://[::]:6443",
        "https://kubernetes.default.svc:0",
        "https://kubernetes.default.svc?token=leak",
        "https://kubernetes.default.svc#frag",
        "https://kubernetes.default.svc/api/$(HOME)",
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
fn gateway_url_validation_rejects_loopback_plaintext_and_hostnames_without_dns() {
    assert!(validate_gateway_url("https://10.96.1.10:8443", "egress_proxy_url", false).is_ok());
    assert!(validate_gateway_url("https://[fd00::10]:8443", "egress_proxy_url", false).is_ok());
    assert!(validate_gateway_url("https://capsem-gw.capsem-system.svc:8443", "egress_proxy_url", true).is_ok());

    for (url, dns) in [
        ("http://10.96.1.10:3128", false),
        ("http://127.0.0.1:3128", false),
        ("https://127.0.0.1:8443", false),
        ("https://[::1]:8443", false),
        ("https://[::ffff:127.0.0.1]:8443", false),
        ("https://localhost:8443", true),
        ("https://localhost.:8443", true),
        ("https://capsem-gw.capsem-system.svc:8443", false),
        ("https://10.96.1.10/$(INJECT)", false),
    ] {
        assert!(
            validate_gateway_url(url, "egress_proxy_url", dns).is_err(),
            "gateway URL {url:?} (dns={dns}) must fail"
        );
    }
}

#[test]
fn dns_label_quantities_labels_tolerations_session_id_and_config_invariants() {
    assert!(validate_dns_label("capsem-sandboxes", "namespace").is_ok());
    assert!(validate_dns_label("Capsem", "namespace").is_err());
    assert!(validate_dns_label("-bad", "namespace").is_err());
    assert!(validate_dns_subdomain("gvisor", "runtime").is_ok());
    assert!(validate_dns_subdomain("kata.clh", "runtime").is_ok());
    assert!(validate_k8s_label_key("example.com/team_name", "label").is_ok());
    assert!(validate_k8s_label_key("bad/prefix/extra", "label").is_err());
    assert!(validate_k8s_label_value("valid-value_1.0", "label").is_ok());
    assert!(validate_k8s_label_value("-bad", "label").is_err());

    assert!(validate_session_id("sess-42_ok").is_ok());
    for bad_sid in ["", "has space", "has\nnewline", "$(SECRET)", &"a".repeat(129)] {
        assert!(
            validate_session_id(bad_sid).is_err(),
            "session_id must fail: {bad_sid:?}"
        );
    }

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

    // Distinct sandbox vs gateway namespaces & forbidden system namespaces.
    let mut same_ns = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    same_ns.gateway_namespace = same_ns.namespace.clone();
    assert!(same_ns.validate().is_err());

    for sys_ns in ["kube-system", "kube-public", "kube-node-lease"] {
        let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
        cfg.namespace = sys_ns.to_string();
        assert!(cfg.validate().is_err(), "system namespace {sys_ns} must fail");
    }

    // Unallowlisted / unsandboxed runtime classes rejected.
    let mut bad_rt = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    bad_rt.runtime = KubernetesRuntime::Custom("custom-unlisted".to_string());
    assert!(bad_rt.validate().is_err());

    for unsafe_rt in ["runc", "crun", "youki"] {
        let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
        cfg.runtime = KubernetesRuntime::Custom(unsafe_rt.to_string());
        cfg.allowed_runtime_classes.push(unsafe_rt.to_string());
        assert!(cfg.validate().is_err(), "unsandboxed runtime {unsafe_rt} must fail");
    }

    // Invalid imagePullPolicy.
    let mut bad_pull = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    bad_pull.image_pull_policy = "Sometimes".to_string();
    assert!(bad_pull.validate().is_err());

    // ca_pem rejected on plaintext http://.
    let mut http_with_ca = KubernetesConfig::new("http://127.0.0.1:6443", SAMPLE_IMAGE);
    http_with_ca.ca_pem = Some(b"-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----".to_vec());
    assert!(http_with_ca.validate().is_err());

    // https:// without ca_pem fails closed at client construction unless allow_public_ca_roots is true.
    let mut no_ca_https = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    assert!(KubernetesHypervisor::new(no_ca_https.clone()).is_err());
    no_ca_https.allow_public_ca_roots = true;
    assert!(KubernetesHypervisor::new(no_ca_https).is_ok());

    // Header-injection / control chars in bearer token rejected.
    let mut bad_tok = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    bad_tok.set_service_account_token("tok\r\nX-Evil: 1");
    assert!(bad_tok.validate().is_err());

    // Reserved capsem.dev/ and app.kubernetes.io/part-of extra_labels rejected.
    for reserved in [LABEL_QUARANTINED, "app.kubernetes.io/part-of"] {
        let mut bad_extra = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
        bad_extra.extra_labels.insert(reserved.to_string(), "val".to_string());
        assert!(bad_extra.validate().is_err(), "reserved label {reserved} must fail");
    }

    // Exists toleration with value AND wildcard empty-key toleration rejected.
    let mut bad_tol = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    bad_tol.tolerations.push(PodToleration {
        key: "capsem.dev/sandbox".to_string(),
        operator: "Exists".to_string(),
        value: Some("invalid".to_string()),
        effect: "NoSchedule".to_string(),
    });
    assert!(bad_tol.validate().is_err());

    let mut wildcard_tol = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    wildcard_tol.tolerations.push(PodToleration {
        key: String::new(),
        operator: "Exists".to_string(),
        value: None,
        effect: String::new(),
    });
    assert!(wildcard_tol.validate().is_err());

    // Command validation blocks empty executable, NUL, and $(VAR) expansion.
    for bad_cmd in [
        vec![String::new()],
        vec!["/bin/sh".to_string(), "a\0b".to_string()],
        vec!["/bin/sh".to_string(), "-c".to_string(), "echo $(HOME)".to_string()],
    ] {
        let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
        cfg.command = bad_cmd;
        assert!(cfg.validate().is_err());
    }

    // Ephemeral storage limit bounds (256Mi..=16Gi matching LimitRange) and workspace <= ephemeral.
    let mut small_eph = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    small_eph.ephemeral_storage_limit = "128Mi".to_string();
    assert!(small_eph.validate().is_err());

    let mut max_eph = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    max_eph.ephemeral_storage_limit = "16Gi".to_string();
    assert!(max_eph.validate().is_ok());

    let mut over_eph = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    over_eph.ephemeral_storage_limit = "17Gi".to_string();
    assert!(over_eph.validate().is_err());

    let mut big_ws = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    big_ws.ephemeral_storage_limit = "2Gi".to_string();
    big_ws.workspace_size_limit = "4Gi".to_string();
    assert!(big_ws.validate().is_err());

    // Zero and excessive termination grace period rejected.
    for bad_grace in [0, 31, 60] {
        let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
        cfg.termination_grace_period_secs = bad_grace;
        assert!(cfg.validate().is_err(), "grace {bad_grace} must fail");
    }

    // Target port 0 rejected.
    let mut bad_tp = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    bad_tp.egress_proxy_target_port = Some(0);
    assert!(bad_tp.validate().is_err());
}

#[test]
fn sanitize_pod_name_prevents_lossy_and_truncation_collisions_with_96bit_suffix() {
    let a = sanitize_pod_name("capsem-sbx", "sess_1").unwrap();
    let b = sanitize_pod_name("capsem-sbx", "sess-1").unwrap();
    let c = sanitize_pod_name("capsem-sbx", "Sess.1").unwrap();
    assert_ne!(a, b);
    assert_ne!(a, c);
    assert_ne!(b, c);
    assert_eq!(a, sanitize_pod_name("capsem-sbx", "sess_1").unwrap());
    let suffix = a.rsplit('-').next().unwrap();
    assert_eq!(suffix.len(), 24);

    let long_prefix = "a".repeat(70);
    let long_1 = sanitize_pod_name("capsem-sbx", &format!("{long_prefix}-1")).unwrap();
    let long_2 = sanitize_pod_name("capsem-sbx", &format!("{long_prefix}-2")).unwrap();
    assert_ne!(long_1, long_2);
    assert!(long_1.len() <= 63);
    assert!(long_2.len() <= 63);
}

#[test]
fn config_debug_redacts_bearer_token_and_partial_eq_compares_tokens() {
    let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    cfg.set_service_account_token("eyJhbGciOiJSUzI1NiJ9.super-secret-token");
    let rendered = format!("{cfg:?}");
    assert!(!rendered.contains("super-secret-token"));
    assert!(rendered.contains("<redacted>"));

    let mut other = cfg.clone();
    assert_eq!(cfg, other);
    other.set_service_account_token("different-token");
    assert_ne!(cfg, other);
}

#[test]
fn invalid_ca_pem_fails_closed_at_client_construction() {
    let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    cfg.ca_pem = Some(b"not-a-valid-pem-certificate".to_vec());
    assert!(KubernetesHypervisor::new(cfg).is_err());
}

#[test]
fn in_cluster_loader_handles_projected_symlinks_rejects_fifo_and_controller_namespace_and_runc() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("..2026_12_16");
    fs::create_dir(&data).unwrap();
    fs::write(data.join("token"), "  sa-jwt-token\n").unwrap();
    fs::write(
        data.join("ca.crt"),
        "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    fs::write(data.join("namespace"), "capsem-system\n").unwrap();
    symlink(&data, dir.path().join("..data")).unwrap();
    symlink("..data/token", dir.path().join("token")).unwrap();
    symlink("..data/ca.crt", dir.path().join("ca.crt")).unwrap();
    symlink("..data/namespace", dir.path().join("namespace")).unwrap();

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
    assert_eq!(cfg.token_path, Some(dir.path().join("token")));
    assert_eq!(
        cfg.service_account_token.as_deref().map(String::as_str),
        Some("sa-jwt-token")
    );

    // Explicitly selecting the controller's own namespace fails closed.
    let env_same_ns = BTreeMap::from([
        ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
        ("CAPSEM_K8S_NAMESPACE", "capsem-system"),
    ]);
    assert!(
        KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
            env_same_ns.get(k).map(|v| (*v).to_string())
        })
        .is_err()
    );

    // Unknown/unsandboxed runtime class in env fails closed.
    for bad_rt in ["runc", "crun", "my-custom"] {
        let env_bad_rt = BTreeMap::from([
            ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
            ("CAPSEM_K8S_RUNTIME_CLASS", bad_rt),
        ]);
        assert!(
            KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
                env_bad_rt.get(k).map(|v| (*v).to_string())
            })
            .is_err(),
            "env runtime {bad_rt} must fail"
        );
    }

    // IPv6 host + numeric IP gateway URL with allow_cluster_dns = false.
    let env_v6 = BTreeMap::from([
        ("KUBERNETES_SERVICE_HOST", "fd00::1"),
        ("KUBERNETES_SERVICE_PORT", "6443"),
        ("CAPSEM_K8S_EGRESS_PROXY", "https://10.96.1.10:8443"),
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
            .is_err()
        );
    }

    // Non-UTF-8 token rejected.
    fs::write(data.join("token"), [0xff_u8, 0xfe]).unwrap();
    assert!(
        KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
            env_v4.get(k).map(|v| (*v).to_string())
        })
        .is_err()
    );

    // Oversized token (> 64 KiB) rejected.
    fs::write(data.join("token"), "a".repeat(70 * 1024)).unwrap();
    assert!(
        KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
            env_v4.get(k).map(|v| (*v).to_string())
        })
        .is_err()
    );

    // FIFO token file fails immediately without blocking.
    fs::remove_file(dir.path().join("token")).unwrap();
    nix::unistd::mkfifo(
        &dir.path().join("token"),
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    assert!(
        KubernetesConfig::from_service_account_dir_with_env(dir.path(), SAMPLE_IMAGE, |k| {
            env_v4.get(k).map(|v| (*v).to_string())
        })
        .is_err()
    );
}

#[test]
fn synthesized_pod_enforces_restricted_pss_unconditional_deny_target_ports_and_no_proxy() {
    let mut cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    cfg.egress_proxy_url = Some("https://10.96.1.10".to_string());
    cfg.egress_proxy_target_port = Some(8443);
    cfg.mcp_gateway_url = Some("https://10.96.1.11:8444".to_string());
    cfg.isolate_user_namespace = true;
    cfg.node_selector = BTreeMap::from([("capsem.dev/sandbox-pool".to_string(), "true".to_string())]);
    cfg.tolerations = vec![PodToleration {
        key: "capsem.dev/sandbox".to_string(),
        operator: "Equal".to_string(),
        value: Some("true".to_string()),
        effect: "NoSchedule".to_string(),
    }];

    let bundle = synthesize_sandbox_bundle(&cfg, "sess-42", &test_vm_config(), &[]).unwrap();
    let pod = &bundle.pod;

    assert_eq!(pod["spec"]["runtimeClassName"], "gvisor");
    assert_eq!(pod["spec"]["hostUsers"], false);
    assert_eq!(pod["spec"]["securityContext"]["fsGroupChangePolicy"], "OnRootMismatch");
    assert_eq!(pod["spec"]["automountServiceAccountToken"], false);
    assert_eq!(pod["spec"]["enableServiceLinks"], false);
    assert_eq!(pod["spec"]["shareProcessNamespace"], false);
    assert_eq!(pod["spec"]["hostNetwork"], false);
    assert_eq!(pod["spec"]["hostPID"], false);
    assert_eq!(pod["spec"]["hostIPC"], false);
    assert_eq!(pod["spec"]["restartPolicy"], "Never");
    assert_eq!(pod["spec"]["activeDeadlineSeconds"], 3600);
    assert_eq!(pod["spec"]["terminationGracePeriodSeconds"], 5);
    assert_eq!(pod["metadata"]["labels"]["app.kubernetes.io/part-of"], "capsem");
    assert_eq!(pod["metadata"]["labels"][LABEL_RUNTIME], "gvisor");
    assert_eq!(pod["metadata"]["labels"][LABEL_QUARANTINED], "false");
    assert!(pod["metadata"]["annotations"].get("capsem.dev/vsock-ports").is_none());

    let c = &pod["spec"]["containers"][0];
    assert_eq!(c["image"], SAMPLE_IMAGE);
    assert_eq!(c["securityContext"]["runAsNonRoot"], true);
    assert_eq!(c["securityContext"]["runAsUser"], SANDBOX_NON_ROOT_UID);
    assert_eq!(c["securityContext"]["readOnlyRootFilesystem"], true);
    assert_eq!(c["securityContext"]["allowPrivilegeEscalation"], false);
    assert_eq!(c["securityContext"]["privileged"], false);
    assert_eq!(c["securityContext"]["procMount"], "Default");
    assert_eq!(c["securityContext"]["capabilities"]["drop"], json!(["ALL"]));
    assert_eq!(c["securityContext"]["seccompProfile"]["type"], "RuntimeDefault");

    let no_proxy = c["env"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "NO_PROXY")
        .unwrap()["value"]
        .as_str()
        .unwrap();
    assert_eq!(no_proxy, "127.0.0.1,localhost,::1,10.96.1.11");

    // Unconditional per-session deny policy matches LABEL_SESSION alone (no quarantined term).
    let qtn_match = bundle.quarantine_policy["spec"]["podSelector"]["matchLabels"]
        .as_object()
        .unwrap();
    assert_eq!(qtn_match.len(), 1);
    assert_eq!(qtn_match[LABEL_SESSION], pod["metadata"]["labels"][LABEL_SESSION]);
    assert!(qtn_match.get(LABEL_QUARANTINED).is_none());

    // Allow policy uses explicit targetPort 8443 (not URL port 443) and Capsem gateway selector.
    let egress = bundle.network_policy["spec"]["egress"].as_array().unwrap();
    assert_eq!(egress.len(), 1);
    assert_eq!(
        egress[0]["to"][0]["podSelector"]["matchLabels"],
        json!({
            "app.kubernetes.io/part-of": "capsem",
            "app.kubernetes.io/component": "gateway"
        })
    );
    assert_eq!(
        egress[0]["ports"],
        json!([
            { "protocol": "TCP", "port": 8443 },
            { "protocol": "TCP", "port": 8444 }
        ])
    );

    // Custom >63-char allowlisted RuntimeClass keeps full spec.runtimeClassName while using <=63-char label.
    let mut long_rt = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);
    let custom_rc = format!("{}.example.com", "r".repeat(58));
    long_rt.runtime = KubernetesRuntime::Custom(custom_rc.clone());
    long_rt.allowed_runtime_classes.push(custom_rc.clone());
    let rt_bundle = synthesize_sandbox_bundle(&long_rt, "sess-rt", &test_vm_config(), &[]).unwrap();
    assert_eq!(rt_bundle.pod["spec"]["runtimeClassName"], custom_rc);
    assert!(rt_bundle.pod["spec"].get("hostUsers").is_none());
    let label_val = rt_bundle.pod["metadata"]["labels"][LABEL_RUNTIME].as_str().unwrap();
    assert!(label_val.len() <= 63);
    assert!(validate_k8s_label_value(label_val, LABEL_RUNTIME).is_ok());
}

#[test]
fn synthesized_pod_rejects_unsupported_vm_config_vsock_unaligned_ram_and_tmp_oversize() {
    let cfg = KubernetesConfig::new("https://kubernetes.default.svc", SAMPLE_IMAGE);

    // Non-empty vsock_ports rejected.
    assert!(synthesize_sandbox_bundle(&cfg, "s0", &test_vm_config(), &[5000]).is_err());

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

    let mut with_disk = test_vm_config();
    with_disk.disk_path = Some(PathBuf::from("/tmp/disk.img"));
    assert!(synthesize_sandbox_bundle(&cfg, "s3", &with_disk, &[]).is_err());

    let mut with_scratch = test_vm_config();
    with_scratch.scratch_disk_path = Some(PathBuf::from("/tmp/scratch.img"));
    assert!(synthesize_sandbox_bundle(&cfg, "s4", &with_scratch, &[]).is_err());

    let mut with_initrd = test_vm_config();
    with_initrd.initrd_path = Some(PathBuf::from("/tmp/initrd"));
    assert!(synthesize_sandbox_bundle(&cfg, "s5", &with_initrd, &[]).is_err());

    let mut with_cmdline = test_vm_config();
    with_cmdline.kernel_cmdline = "console=ttyS0".to_string();
    assert!(synthesize_sandbox_bundle(&cfg, "s6", &with_cmdline, &[]).is_err());

    let mut with_hash = test_vm_config();
    with_hash.expected_kernel_hash = Some("abc".to_string());
    assert!(synthesize_sandbox_bundle(&cfg, "s7", &with_hash, &[]).is_err());

    // Exact byte-bound & MiB-alignment checks (16 GiB + 1 byte must fail).
    let mut unaligned = test_vm_config();
    unaligned.ram_bytes = 256 * 1024 * 1024 + 1;
    assert!(synthesize_sandbox_bundle(&cfg, "s8", &unaligned, &[]).is_err());

    let mut over_max = test_vm_config();
    over_max.ram_bytes = 16 * 1024 * 1024 * 1024 + 1;
    assert!(synthesize_sandbox_bundle(&cfg, "s9", &over_max, &[]).is_err());

    // Minimum 256 MiB RAM works with default 128 MiB /tmp, fails with 129 MiB /tmp.
    let mut min_ram = test_vm_config();
    min_ram.ram_bytes = 256 * 1024 * 1024;
    assert!(synthesize_sandbox_bundle(&cfg, "s10", &min_ram, &[]).is_ok());
    let mut big_tmp = cfg;
    big_tmp.tmp_size_limit = "129Mi".to_string();
    assert!(synthesize_sandbox_bundle(&big_tmp, "s11", &min_ram, &[]).is_err());
}

#[test]
fn status_classification_and_error_snippet_sanitization() {
    assert_eq!(pod_phase_to_vm_state("Pending"), VmState::Booting);
    assert_eq!(pod_phase_to_vm_state("Running"), VmState::Running);
    assert_eq!(pod_phase_to_vm_state("Succeeded"), VmState::Stopped);
    assert_eq!(pod_phase_to_vm_state("Failed"), VmState::Error);
    assert_eq!(pod_phase_to_vm_state("SomethingElse"), VmState::Unknown);

    // OOMKilled exit 137 preserved.
    let oom = decode_pod_status(
        br#"{"status":{"phase":"Failed","containerStatuses":[{"state":{"terminated":{"reason":"OOMKilled","exitCode":137}}}]}}"#,
    )
    .unwrap();
    assert_eq!(oom.state, VmState::Error);
    assert_eq!(oom.terminal_reason.as_deref(), Some("OOMKilled (exit 137)"));

    // DeadlineExceeded combined with terminated detail.
    let dl = decode_pod_status(
        br#"{"status":{"phase":"Failed","reason":"DeadlineExceeded","containerStatuses":[{"state":{"terminated":{"reason":"Error","exitCode":143}}}]}}"#,
    )
    .unwrap();
    assert_eq!(
        dl.terminal_reason.as_deref(),
        Some("DeadlineExceeded: Error (exit 143)")
    );

    // Unschedulable condition captured as waiting_reason without terminal_reason.
    let unsched = decode_pod_status(
        br#"{"status":{"phase":"Pending","conditions":[{"type":"PodScheduled","status":"False","reason":"Unschedulable","message":"0/3 nodes match"}]}}"#,
    )
    .unwrap();
    assert_eq!(unsched.state, VmState::Booting);
    assert_eq!(unsched.terminal_reason, None);
    assert_eq!(
        unsched.waiting_reason.as_deref(),
        Some("Unschedulable: 0/3 nodes match")
    );

    // Succeeded produces a reason.
    let ok_obs = decode_pod_status(br#"{"status":{"phase":"Succeeded"}}"#).unwrap();
    assert_eq!(ok_obs.state, VmState::Stopped);
    assert!(ok_obs.terminal_reason.is_some());

    // Default response is Unknown.
    assert_eq!(classify_pod_status(Default::default()).state, VmState::Unknown);

    // Error snippet strips control, bidi override (U+202E), zero-width (U+200B), and caps at 512 bytes.
    let dirty = format!("err\x1b[31m\r\n\u{202e}bidi\u{200b} {}", "x".repeat(1000));
    let clean = sanitize_error_snippet(dirty.as_bytes());
    assert!(clean.len() <= MAX_ERROR_SNIPPET_BYTES);
    assert!(clean.bytes().all(|b| (0x20..=0x7e).contains(&b)));
    assert!(!clean.contains('\x1b'));

    // CreateContainerConfigError stays non-terminal; terminal phase beats deletionTimestamp;
    // failed init container beats an earlier exit-0 init container.
    let cfg_wait = decode_pod_status(
        br#"{"status":{"phase":"Pending","containerStatuses":[{"state":{"waiting":{"reason":"CreateContainerConfigError"}}}]}}"#,
    )
    .unwrap();
    assert_eq!(cfg_wait.state, VmState::Booting);
    assert_eq!(cfg_wait.terminal_reason, None);

    let evicted = decode_pod_status(
        br#"{"metadata":{"deletionTimestamp":"2026-12-16T18:00:00Z"},"status":{"phase":"Failed","reason":"Evicted"}}"#,
    )
    .unwrap();
    assert_eq!(evicted.state, VmState::Error);
    assert_eq!(evicted.terminal_reason.as_deref(), Some("Evicted"));

    let init_fail = decode_pod_status(
        br#"{"status":{"phase":"Failed","initContainerStatuses":[{"state":{"terminated":{"reason":"Completed","exitCode":0}}},{"state":{"terminated":{"reason":"Error","exitCode":2}}}]}}"#,
    )
    .unwrap();
    assert_eq!(init_fail.terminal_reason.as_deref(), Some("Error (exit 2)"));

    // Watch ERROR event with string `"status":"Failure"` decodes cleanly without failing.
    let err_ev = decode_watch_event(
        br#"{"type":"ERROR","object":{"kind":"Status","apiVersion":"v1","status":"Failure","code":410,"message":"too old"}}"#,
    )
    .unwrap();
    assert_eq!(err_ev.event_type, "ERROR");
    assert!(matches!(
        err_ev.object,
        WatchEventObject::Status { code: Some(410), .. }
    ));

    // DELETED watch event preserves genuine terminal detail from the final Pod object.
    let del_ev = decode_watch_event(
        br#"{"type":"DELETED","object":{"metadata":{"uid":"u1"},"status":{"phase":"Failed","containerStatuses":[{"state":{"terminated":{"reason":"OOMKilled","exitCode":137}}}]}}}"#,
    )
    .unwrap();
    let WatchEventObject::Pod(del_pod) = del_ev.object else {
        panic!("expected Pod object on DELETED event");
    };
    let del_obs = PodObservation::deleted_from(*del_pod);
    assert_eq!(del_obs.state, VmState::Error);
    assert_eq!(del_obs.terminal_reason.as_deref(), Some("OOMKilled (exit 137)"));

    // Stricter OCI grammar (mixed separators, leading '+' port), '$$' expansion, total command cap,
    // and retained controller_namespace validation.
    let digest = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    assert!(validate_digest_pinned_image(&format!("ghcr.io/org/a._b@{digest}")).is_err());
    assert!(validate_digest_pinned_image(&format!("ghcr.io:+443/org/app@{digest}")).is_err());
    assert!(validate_session_id("sess-$$-1").is_err());
    let mut cfg = KubernetesConfig::new("http://127.0.0.1:8080", SAMPLE_IMAGE);
    cfg.command = vec!["x".repeat(4000); 5];
    assert!(cfg.validate().is_err(), "total command bytes > 16 KiB must be rejected");
    cfg.command = vec!["echo".to_string(), "$$HOME".to_string()];
    assert!(
        cfg.validate().is_err(),
        "'$$' expansion syntax in command must be rejected"
    );
    cfg.command.clear();
    // Mutating namespace on a config loaded from a projected service-account directory (with a
    // distinct gateway namespace) must fail validate() against the recorded controller_namespace.
    let sa_dir = tempfile::tempdir().unwrap();
    fs::write(sa_dir.path().join("token"), "tok-in-cluster\n").unwrap();
    fs::write(
        sa_dir.path().join("ca.crt"),
        "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    fs::write(sa_dir.path().join("namespace"), "capsem-ctrl\n").unwrap();
    let mut loaded = KubernetesConfig::from_service_account_dir_with_env(sa_dir.path(), SAMPLE_IMAGE, |k| match k {
        "KUBERNETES_SERVICE_HOST" => Some("10.96.0.1".to_string()),
        "CAPSEM_K8S_NAMESPACE" => Some("capsem-sandboxes".to_string()),
        "CAPSEM_K8S_GATEWAY_NAMESPACE" => Some("capsem-gateway".to_string()),
        _ => None,
    })
    .unwrap();
    assert_eq!(loaded.gateway_namespace, "capsem-gateway");
    loaded.namespace = "capsem-ctrl".to_string();
    assert!(
        loaded.validate().is_err(),
        "mutating namespace to recorded controller_namespace must fail validate()"
    );
    assert!(
        validate_gateway_url("https://10.96.0.2:8443/a$$b", "egress_proxy_url", false).is_err(),
        "gateway URL containing '$$' must be rejected"
    );
    assert!(
        super::validation::is_forbidden_ip("fd20:ce::254".parse().unwrap()),
        "GCE IPv6 metadata address fd20:ce::254 must be rejected"
    );
    // Incomplete PodList JSON (missing items or empty/missing resourceVersion) must fail closed.
    assert!(decode_pod_list(b"{}").is_err());
    assert!(decode_pod_list(br#"{"metadata":{},"items":[]}"#).is_err());
    assert!(decode_pod_list(br#"{"metadata":{"resourceVersion":""},"items":[]}"#).is_err());
    assert!(decode_pod_list(br#"{"metadata":{"resourceVersion":"7"}}"#).is_err());
    assert!(decode_pod_list(br#"{"metadata":{"resourceVersion":"7","continue":"tok"},"items":[]}"#).is_err());
    assert_eq!(
        decode_pod_list(br#"{"metadata":{"resourceVersion":"7"},"items":[]}"#).unwrap(),
        ("7".to_string(), None)
    );

    // UID mismatch detection must not false-positive on Pod names containing "uid" or on
    // ResourceVersion precondition failures.
    assert!(!super::client::is_uid_mismatch_text(
        r#"Pod "capsem-sbx-liquid-123" is invalid: spec.activeDeadlineSeconds"#
    ));
    assert!(!super::client::is_uid_mismatch_text(
        "Precondition failed: ResourceVersion in precondition: 12"
    ));
    assert!(super::client::is_uid_mismatch_text(
        r#"Pod "capsem-sbx-x" is invalid: metadata.uid: field is immutable"#
    ));
    assert!(super::client::is_uid_mismatch_text(
        "the UID in the precondition (a) does not match the UID in record (b)"
    ));
    // Debug formatting must never leak the bearer token.
    let mut dbg_cfg = KubernetesConfig::new("http://127.0.0.1:8080", SAMPLE_IMAGE);
    dbg_cfg.set_service_account_token("super-secret-k8s-token-xyz");
    let dbg_hv = KubernetesHypervisor::new(dbg_cfg).unwrap();
    assert!(!format!("{dbg_hv:?}").contains("super-secret-k8s-token-xyz"));
}

#[test]
fn log_cursor_and_bounded_splitter_deduplicate_and_cap_lines() {
    let mut cursor = LogCursor::default();
    let (s1, _, wm0) = cursor.begin_stream();
    let (p1, c1) = cursor
        .plan_line(b"2026-12-16T18:00:00.500000000Z hello\n", false, s1, wm0)
        .unwrap();
    assert_eq!(p1, b"hello\n");
    cursor.commit(c1);
    assert_eq!(cursor.since_time_param().as_deref(), Some("2026-12-16T18%3A00%3A00Z"));

    // Identical timestamp on reconnect (new stream_id) is deduplicated; older timestamp is skipped.
    let (s2, _, wm1) = cursor.begin_stream();
    assert!(cursor
        .plan_line(b"2026-12-16T18:00:00.100000000Z old\n", false, s2, wm1)
        .is_none());
    assert!(cursor
        .plan_line(b"2026-12-16T18:00:00.500000000Z hello\n", false, s2, wm1)
        .is_none());
    // Same nanosecond with different payload passes.
    let (p2, c2) = cursor
        .plan_line(b"2026-12-16T18:00:00.500000000Z world\n", false, s2, wm1)
        .unwrap();
    assert_eq!(p2, b"world\n");
    cursor.commit(c2);

    // Oversized newline-free line splits into <= MAX_LOG_LINE_BYTES slices.
    let mut splitter = BoundedLineSplitter::default();
    let big = vec![b'a'; MAX_LOG_LINE_BYTES + 100];
    let parts = splitter.push(&big);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].0.len(), MAX_LOG_LINE_BYTES);
    assert!(!parts[0].1);
    let tail = splitter.finish().unwrap();
    assert_eq!(tail.0.len(), 100);
    assert!(tail.1);
}

#[tokio::test]
async fn serial_console_returns_negative_input_fd_mirrors_log_and_closes_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("serial.log");
    let writer = capsem_foundation::telemetry::CappedLogWriter::open(&log_path, 4096)
        .unwrap()
        .shared();
    let console = KubernetesSerialConsole::new(Some(writer));
    assert_eq!(console.input_fd(), -1);

    let mut sub = console.subscribe();
    console.push_chunk(b"").unwrap();
    console.push_chunk_async(b"boot-line-1\n".to_vec()).await.unwrap();
    assert_eq!(sub.recv().await.unwrap(), b"boot-line-1\n");
    // Read via the repository's mandatory rotation-aware log reader.
    let persisted = capsem_foundation::telemetry::read_log_tail_bytes(&log_path, 4096).unwrap();
    assert_eq!(persisted, b"boot-line-1\n");

    drop(console);
    assert!(matches!(
        sub.recv().await,
        Err(tokio::sync::broadcast::error::RecvError::Closed)
    ));
}
