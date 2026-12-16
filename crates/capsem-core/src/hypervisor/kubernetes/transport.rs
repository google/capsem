//! HTTP transport, TLS pinning, DNS SSRF guard, token rotation, and bounded body readers
//! for the Kubernetes REST API client.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use capsem_crypto::secrets::{constant_time_eq, Zeroizing};
use http::HeaderValue;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use crate::net::upstream_address::resolve_upstream;

use super::config::{read_bounded_zeroizing_string, validate_bearer_token, MAX_SA_TOKEN_BYTES};
use super::status::sanitize_error_snippet;
use super::validation::is_forbidden_ip;

/// Maximum bytes drained from an error or keep-alive response body (16 KiB).
pub(super) const MAX_ERROR_BODY_BYTES: usize = 16 * 1024;

/// Interval between proactive reloads of a projected ServiceAccount token file.
const TOKEN_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

struct CachedToken {
    header: HeaderValue,
    raw: Zeroizing<String>,
    loaded_at: Instant,
    generation: u64,
}

/// Bearer token provider with proactive reload and generation-tracked `401` refresh.
pub(super) struct TokenSource {
    path: Option<PathBuf>,
    cached: tokio::sync::RwLock<Option<CachedToken>>,
}

impl TokenSource {
    pub(super) fn new(initial: Option<Zeroizing<String>>, path: Option<PathBuf>) -> Result<Self> {
        let cached = match initial {
            Some(raw) => Some(build_cached_token(raw, 1)?),
            None => None,
        };
        Ok(Self {
            path,
            cached: tokio::sync::RwLock::new(cached),
        })
    }

    /// Return the current sensitive `Authorization` header paired with its rotation generation.
    pub(super) async fn current_header(&self) -> Option<(HeaderValue, u64)> {
        let stale_gen = {
            let guard = self.cached.read().await;
            if let Some(entry) = guard.as_ref() {
                if self.path.is_none() || entry.loaded_at.elapsed() < TOKEN_REFRESH_INTERVAL {
                    return Some((entry.header.clone(), entry.generation));
                }
                Some(entry.generation)
            } else if self.path.is_none() {
                return None;
            } else {
                None
            }
        };
        if let Err(err) = self.reload_from_disk(stale_gen).await {
            tracing::warn!(error = %err, "failed to refresh Kubernetes service account token; keeping cached token");
        }
        let guard = self.cached.read().await;
        guard.as_ref().map(|entry| (entry.header.clone(), entry.generation))
    }

    /// Reload the token file after an HTTP `401` response.
    ///
    /// Returns `true` if a newer token generation is now cached (either reloaded by this call or
    /// already rotated by a concurrent caller while the failed request was in flight).
    pub(super) async fn reload_on_unauthorized(&self, failed_gen: Option<u64>) -> bool {
        if self.path.is_none() {
            return false;
        }
        match self.reload_from_disk(failed_gen).await {
            Ok(changed) => changed,
            Err(err) => {
                tracing::warn!(error = %err, "failed to reload Kubernetes service account token after HTTP 401");
                false
            }
        }
    }

    async fn reload_from_disk(&self, observed_gen: Option<u64>) -> Result<bool> {
        let Some(path) = self.path.clone() else {
            return Ok(false);
        };
        let mut guard = self.cached.write().await;
        if let Some(current) = guard.as_ref() {
            if observed_gen.map_or(current.generation > 0, |seen| current.generation > seen) {
                return Ok(true);
            }
        }
        let fresh = tokio::task::spawn_blocking(move || {
            read_bounded_zeroizing_string(&path, MAX_SA_TOKEN_BYTES, "in-cluster service account token")
        })
        .await
        .context("token reload blocking task failed")??;
        validate_bearer_token(&fresh)?;
        let (changed, next_gen) = match guard.as_ref() {
            Some(prev) => {
                let is_new = !constant_time_eq(prev.raw.as_bytes(), fresh.as_bytes());
                let generation = if is_new {
                    prev.generation.saturating_add(1)
                } else {
                    prev.generation
                };
                (is_new, generation)
            }
            None => (true, 1),
        };
        *guard = Some(build_cached_token(fresh, next_gen)?);
        drop(guard);
        Ok(changed)
    }
}

fn build_cached_token(raw: Zeroizing<String>, generation: u64) -> Result<CachedToken> {
    let mut header_str = Zeroizing::new(String::with_capacity(7 + raw.len()));
    header_str.push_str("Bearer ");
    header_str.push_str(raw.as_str());
    let mut header = HeaderValue::from_str(header_str.as_str()).context("invalid bearer token header value")?;
    header.set_sensitive(true);
    Ok(CachedToken {
        header,
        raw,
        loaded_at: Instant::now(),
        generation,
    })
}

/// DNS resolver that rejects answers pointing at forbidden link-local/IMDS/unspecified/
/// multicast/broadcast/reserved IP addresses at connect time.
pub(super) struct SafeKubeDnsResolver;

impl reqwest::dns::Resolve for SafeKubeDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs = resolve_upstream(&host, 0).await.map_err(std::io::Error::other)?;
            for addr in &addrs {
                if is_forbidden_ip(addr.ip()) {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("DNS resolution for {host:?} returned forbidden IP {}", addr.ip()),
                    )) as Box<dyn std::error::Error + Send + Sync>);
                }
            }
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Build an explicit TLS 1.2+ `rustls::ClientConfig` pinned to `ca_pem` (or `webpki-roots` only
/// when `allow_public_ca_roots` is explicitly enabled), using `capsem-crypto`'s provider.
pub(super) fn build_tls_config(
    is_https: bool,
    ca_pem: Option<&[u8]>,
    allow_public_ca_roots: bool,
) -> Result<rustls::ClientConfig> {
    let mut root_store = rustls::RootCertStore::empty();
    if is_https {
        if let Some(pem) = ca_pem {
            let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem)
                .collect::<std::result::Result<Vec<_>, _>>()
                .context("failed to parse Kubernetes cluster CA PEM bundle")?;
            ensure!(
                !certs.is_empty(),
                "Kubernetes cluster CA PEM bundle contained no certificates"
            );
            for cert in certs {
                root_store
                    .add(cert)
                    .context("failed to add certificate from Kubernetes cluster CA PEM bundle")?;
            }
        } else {
            ensure!(
                allow_public_ca_roots,
                "https:// Kubernetes api_server requires ca_pem unless allow_public_ca_roots is explicitly enabled"
            );
            root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
    }
    let provider = Arc::new(capsem_crypto::tls::provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("failed to configure TLS 1.2+ protocol versions")?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    // Workspace reqwest builds without the `http2` feature; advertise HTTP/1.1 explicitly.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Read a complete structured response body up to `max_bytes`, failing explicitly if a single
/// byte exceeds the limit instead of silently truncating mid-JSON.
pub(super) async fn read_bounded_exact(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length() {
        ensure!(
            len <= max_bytes as u64,
            "Kubernetes HTTP response declared {len} bytes, exceeding limit of {max_bytes} bytes"
        );
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.context("reading Kubernetes HTTP response chunk")? {
        ensure!(
            out.len().saturating_add(chunk.len()) <= max_bytes,
            "Kubernetes HTTP response exceeded limit of {max_bytes} bytes"
        );
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Read up to `max_bytes` as a deliberately truncated diagnostic prefix (or keep-alive drain).
async fn read_truncated_prefix(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while out.len() < max_bytes {
        let Some(chunk) = resp.chunk().await.context("reading Kubernetes HTTP response chunk")? else {
            break;
        };
        let remaining = max_bytes - out.len();
        let take = chunk.len().min(remaining);
        out.extend_from_slice(&chunk[..take]);
    }
    Ok(out)
}

pub(super) async fn drain_bounded_response(resp: reqwest::Response) {
    let _ = read_truncated_prefix(resp, MAX_ERROR_BODY_BYTES).await;
}

pub(super) async fn read_bounded_sanitized_text(resp: reqwest::Response, max_bytes: usize) -> String {
    match read_truncated_prefix(resp, max_bytes).await {
        Ok(bytes) => sanitize_error_snippet(&bytes),
        Err(_) => String::new(),
    }
}
