//! Strict fail-closed validators for Kubernetes backend configuration and identifiers.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{bail, ensure, Context, Result};
use reqwest::Url;

use super::PodToleration;

/// Maximum accepted length of a raw Capsem `session_id` injected into Pod metadata/env.
const MAX_SESSION_ID_BYTES: usize = 128;

/// Well-known cloud metadata hostnames rejected before DNS resolution.
const FORBIDDEN_METADATA_HOSTS: &[&str] = &["metadata.google.internal", "metadata.goog", "instance-data"];

/// Reserved Kubernetes system namespaces where untrusted sandbox Pods must never run.
pub(crate) const FORBIDDEN_SANDBOX_NAMESPACES: &[&str] = &["kube-system", "kube-public", "kube-node-lease"];

/// Validate that a `session_id` is bounded, printable ASCII without whitespace or
/// Kubernetes `$(VAR)` expansion sequences.
pub fn validate_session_id(session_id: &str) -> Result<()> {
    ensure!(!session_id.is_empty(), "session_id must not be empty");
    ensure!(
        session_id.len() <= MAX_SESSION_ID_BYTES,
        "session_id exceeds maximum length of {MAX_SESSION_ID_BYTES} bytes"
    );
    ensure!(
        session_id.bytes().all(|b| (0x21..=0x7e).contains(&b)),
        "session_id must contain only printable non-whitespace ASCII characters"
    );
    ensure!(
        !session_id.contains("$(") && !session_id.contains("$$"),
        "session_id must not contain Kubernetes variable expansion syntax '$(' or '$$'"
    );
    Ok(())
}

/// Validate that a Kubernetes API URL is parsed cleanly, carries no embedded credentials,
/// control characters, query, fragment, path traversal, or `$(` expansion tokens, blocks
/// link-local/IMDS/unspecified/multicast/broadcast/reserved numeric IP targets (plus known
/// metadata hostnames), and uses `https://` (or canonical numeric loopback `http://127.0.0.1`
/// / `http://[::1]`).
///
/// Note: Private RFC 1918, ULA (excluding `fd00:ec2::254`), and CGNAT (excluding
/// `100.100.100.200`) addresses remain permitted because Kubernetes API servers routinely
/// run on internal cluster networks. Hostname answers are re-checked against
/// `is_forbidden_ip` at connect time by `KubeApiClient`.
pub fn validate_api_url(url: &str) -> Result<Url> {
    ensure!(!url.is_empty(), "URL must not be empty");
    ensure!(
        url == url.trim() && !url.chars().any(char::is_whitespace) && !url.bytes().any(|b| b < 0x20 || b == 0x7f),
        "URL must not contain whitespace or ASCII control characters"
    );
    ensure!(
        !url.contains("$("),
        "URL must not contain Kubernetes variable expansion syntax '$('"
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

    let raw_host = extract_raw_authority_host(authority)?;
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
    let normalized_name = unbracketed.trim_end_matches('.').to_ascii_lowercase();
    ensure!(
        !FORBIDDEN_METADATA_HOSTS.contains(&normalized_name.as_str()),
        "URL must not target a cloud metadata hostname: {host}"
    );
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        ensure!(
            !is_forbidden_ip(ip),
            "URL must not target link-local/metadata, multicast, broadcast, reserved, or unspecified IP addresses: {ip}"
        );
    }

    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" => {
            // Require canonical dotted-quad 127.0.0.1 or [::1] in the raw authority so
            // inet_aton shorthands like 0x7f000001 or 127.1 are not accepted silently.
            let raw_ip = raw_host.parse::<IpAddr>().ok();
            let parsed_ip = unbracketed.parse::<IpAddr>().ok();
            let is_canonical_loopback = raw_ip.is_some()
                && raw_ip == parsed_ip
                && matches!(
                    parsed_ip,
                    Some(IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V6(Ipv6Addr::LOCALHOST))
                );
            ensure!(
                is_canonical_loopback,
                "plaintext http:// URL is only permitted for exact numeric loopback IPs (127.0.0.1 / [::1])"
            );
            Ok(parsed)
        }
        scheme => bail!("URL scheme {scheme:?} is not supported; use https:// (or loopback http://)"),
    }
}

/// Validate a sandbox-facing gateway URL (`egress_proxy_url` or `mcp_gateway_url`).
///
/// Unlike `validate_api_url`, gateway URLs are dialed from *inside* the sandbox Pod:
/// - `https://` is required unconditionally.
/// - Loopback hosts (`127.0.0.0/8`, `::1`, `localhost`) are rejected because they
///   resolve to the sandbox Pod itself rather than the gateway.
/// - When `allow_cluster_dns` is `false`, the host must be a numeric IP literal because
///   the sandbox's `NetworkPolicy` blocks DNS egress.
pub fn validate_gateway_url(url: &str, field: &str, allow_cluster_dns: bool) -> Result<Url> {
    ensure!(
        !url.contains("$$"),
        "{field} must not contain '$$' (Kubernetes env-var expansion syntax)"
    );
    let parsed = validate_api_url(url).with_context(|| format!("invalid {field}"))?;
    ensure!(
        parsed.scheme() == "https",
        "{field} must use https:// (plaintext http:// is rejected)"
    );
    let host = parsed
        .host_str()
        .with_context(|| format!("{field} must include a host"))?;
    let unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let lower = unbracketed.trim_end_matches('.').to_ascii_lowercase();
    ensure!(
        lower != "localhost",
        "{field} must not target loopback hostname {host:?}"
    );
    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        ensure!(
            !ip.to_canonical().is_loopback(),
            "{field} must not target loopback IP address {ip}"
        );
    } else {
        ensure!(
            allow_cluster_dns,
            "{field} uses hostname {host:?} while allow_cluster_dns is false; use a numeric IP literal or enable allow_cluster_dns"
        );
    }
    Ok(parsed)
}

fn extract_raw_authority_host(authority: &str) -> Result<&str> {
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']').context("URL authority has unclosed IPv6 bracket")?;
        Ok(&rest[..end])
    } else {
        Ok(authority.split(':').next().unwrap_or(""))
    }
}

/// Returns `true` for numeric IP addresses that must never be dialed for Kubernetes API
/// or gateway control traffic (link-local, cloud metadata/WireServer, `0.0.0.0/8`,
/// multicast, broadcast, reserved IPv4, and IPv6 addresses embedding those forms).
///
/// Private cluster-network ranges (RFC 1918, ULA excluding `fd00:ec2::254`, CGNAT
/// excluding `100.100.100.200`) and loopback (`127.0.0.1`, `::1`) return `false` here;
/// callers apply loopback and plaintext rules separately.
pub(crate) fn is_forbidden_ip(ip: IpAddr) -> bool {
    const AWS_IPV6_IMDS: Ipv6Addr = Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);
    const GCE_IPV6_IMDS: Ipv6Addr = Ipv6Addr::new(0xfd20, 0x00ce, 0, 0, 0, 0, 0, 0x0254);
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return false;
            }
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_forbidden_ipv4(v4);
            }
            let segments = v6.segments();
            // Deprecated IPv4-compatible form (::w.x.y.z), e.g. ::169.254.169.254.
            if segments[..6] == [0; 6] {
                let embedded = Ipv4Addr::from((u32::from(segments[6]) << 16) | u32::from(segments[7]));
                return is_forbidden_ipv4(embedded);
            }
            v6.is_unspecified()
                || v6.is_multicast()
                || v6 == AWS_IPV6_IMDS
                || v6 == GCE_IPV6_IMDS
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] == 0x2002
                    && is_forbidden_ipv4(Ipv4Addr::from((u32::from(segments[1]) << 16) | u32::from(segments[2]))))
                || (segments[0] == 0x0064
                    && segments[1] == 0xff9b
                    && ((segments[2..6] == [0; 4]) || segments[2] == 0x0001)
                    && is_forbidden_ipv4(Ipv4Addr::from((u32::from(segments[6]) << 16) | u32::from(segments[7]))))
        }
    }
}

fn is_forbidden_ipv4(v4: Ipv4Addr) -> bool {
    const ALIBABA_IMDS: Ipv4Addr = Ipv4Addr::new(100, 100, 100, 200);
    const ORACLE_METADATA: Ipv4Addr = Ipv4Addr::new(192, 0, 0, 192);
    const AZURE_WIRESERVER: Ipv4Addr = Ipv4Addr::new(168, 63, 129, 16);
    let [a, _, _, _] = v4.octets();
    a == 0
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_multicast()
        || a >= 240
        || v4 == ALIBABA_IMDS
        || v4 == ORACLE_METADATA
        || v4 == AZURE_WIRESERVER
}

pub(crate) fn validate_service_host(host: &str) -> Result<()> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        ensure!(
            !is_forbidden_ip(ip),
            "KUBERNETES_SERVICE_HOST must not be a link-local, metadata, multicast, reserved, or unspecified IP: {ip}"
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

pub(crate) fn validate_toleration(tol: &PodToleration) -> Result<()> {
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
    ensure!(
        !tol.key.is_empty(),
        "toleration key must not be empty (wildcard tolerations match control-plane taints)"
    );
    validate_k8s_label_key(&tol.key, "tolerations.key")?;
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

pub(crate) fn validate_command(command: &[String]) -> Result<()> {
    const MAX_ARGS: usize = 64;
    const MAX_ARG_BYTES: usize = 4096;
    // Keep total command bytes well under `MAX_POD_STATUS_BYTES` (256 KiB) so the echoed
    // `POST Pod` response always fits within the bounded metadata read.
    const MAX_TOTAL_COMMAND_BYTES: usize = 16 * 1024;
    ensure!(
        command.len() <= MAX_ARGS,
        "command exceeds maximum of {MAX_ARGS} arguments"
    );
    if let Some(first) = command.first() {
        ensure!(!first.is_empty(), "command executable (command[0]) must not be empty");
    }
    let mut total_bytes = 0usize;
    for (idx, arg) in command.iter().enumerate() {
        ensure!(
            arg.len() <= MAX_ARG_BYTES,
            "command[{idx}] exceeds maximum length of {MAX_ARG_BYTES} bytes"
        );
        total_bytes = total_bytes.saturating_add(arg.len());
        ensure!(
            total_bytes <= MAX_TOTAL_COMMAND_BYTES,
            "total command length exceeds maximum of {MAX_TOTAL_COMMAND_BYTES} bytes"
        );
        ensure!(
            !arg.bytes().any(|b| b == 0),
            "command[{idx}] must not contain NUL bytes"
        );
        ensure!(
            !arg.contains("$(") && !arg.contains("$$"),
            "command[{idx}] must not contain Kubernetes variable expansion syntax '$(' or '$$'"
        );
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
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0),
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
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'.' | b'_' | b'-'))
            && !seg.contains("..")
            && !seg.contains("___")
            && !bytes.windows(2).any(|w| {
                let is_sep = |b: u8| matches!(b, b'.' | b'_' | b'-');
                is_sep(w[0]) && is_sep(w[1]) && w[0] != w[1]
            }),
        "sandbox image repository segment contains invalid OCI characters: {full_image:?}"
    );
    Ok(())
}
