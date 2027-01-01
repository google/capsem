//! Corp config provisioning from URL sources.
//!
//! Enterprise users installing via CLI can provision corp config without
//! requiring root access to /etc/capsem/. Config is installed to
//! ~/.capsem/corp.toml with source metadata in ~/.capsem/corp-source.json.

use capsem_foundation::unix::fs::atomic_write_private;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use super::SettingsFile;

/// Default refresh interval in hours.
const DEFAULT_REFRESH_INTERVAL_HOURS: u32 = 24;

/// Longest a source may take to answer, body included.
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Largest config accepted. A source that keeps sending would otherwise fill the
/// service's memory.
const MAX_CORP_CONFIG_BYTES: usize = 8 * 1024 * 1024;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Corp source metadata stored in ~/.capsem/corp-source.json.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorpSource {
    /// URL the config was fetched from (None if provisioned from inline TOML).
    pub url: Option<String>,
    /// Deprecated legacy field. Local config sources must use file:// URLs.
    pub file_path: Option<String>,
    /// Unix timestamp (seconds) of when the config was fetched/installed.
    pub fetched_at: u64,
    /// HTTP ETag for conditional refresh.
    pub etag: Option<String>,
    /// Blake3 hash of the corp.toml content.
    pub content_hash: String,
    /// Refresh interval in hours (from corp.toml, default 24).
    pub refresh_interval_hours: u32,
}

fn validate_remote_source(url: &Url) -> Result<()> {
    if url.scheme() != "https" {
        bail!("remote corp config authority requires HTTPS; use file:///absolute/path for local config");
    }
    if !url.username().is_empty() || url.password().is_some() || !url.has_host() {
        bail!("remote corp config authority requires an HTTPS origin without URL credentials");
    }
    Ok(())
}

fn remote_client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .timeout(FETCH_TIMEOUT)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("corp config redirect limit exceeded");
            }
            match validate_remote_source(attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(error) => attempt.error(error.to_string()),
            }
        }))
        .build()
        .context("build corp config HTTPS client")
}

async fn fetch_remote_response(url: &Url, etag: Option<&str>) -> Result<Response> {
    validate_remote_source(url)?;
    let client = remote_client()?;
    let mut request = client.get(url.clone()).header("User-Agent", "capsem");
    if let Some(etag) = etag {
        request = request.header("If-None-Match", etag);
    }
    let response = request.send().await.context("failed to fetch corp config")?;
    validate_remote_source(response.url()).context("corp config redirect crossed its authenticated authority")?;
    Ok(response)
}

/// Fetch corp config from an authenticated URL, validate it as TOML, and return the content + ETag.
pub async fn fetch_corp_config(url: &str) -> Result<(String, Option<String>)> {
    fetch_if_changed(url, None)
        .await?
        .context("corp config source sent no content")
}

/// `None` when the server still has the version `etag` names.
async fn fetch_if_changed(url: &str, etag: Option<&str>) -> Result<Option<(String, Option<String>)>> {
    let parsed = Url::parse(url).with_context(|| {
        format!("corp config source must be a URL: use https://... or file:///absolute/path, got {url}")
    })?;
    info!(url = %url, "fetching corp config");

    if parsed.scheme() == "file" {
        if !has_scheme_authority_prefix(url, "file") {
            anyhow::bail!("corp config file URL must start with file://: {url}");
        }
        let path = parsed
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("corp config file URL must be absolute: {url}"))?;
        let body = read_local_body(&path).with_context(|| format!("read corp config {}", path.display()))?;
        validate_corp_toml(&body)?;
        return Ok(Some((body, None)));
    }

    validate_remote_source(&parsed)?;
    if !has_scheme_authority_prefix(url, parsed.scheme()) {
        anyhow::bail!("corp config source must use https:// or file:// URLs, got {url}");
    }

    let resp = fetch_remote_response(&parsed, etag).await?;
    if etag.is_some() && resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(None);
    }

    if !resp.status().is_success() {
        anyhow::bail!("corp config fetch failed: HTTP {} for {}", resp.status(), url);
    }

    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(String::from);

    let body = read_remote_body(resp).await?;
    validate_corp_toml(&body)?;

    Ok(Some((body, etag)))
}

async fn read_remote_body(mut response: Response) -> Result<String> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.context("failed to read corp config body")? {
        if chunk.len() > MAX_CORP_CONFIG_BYTES - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).context("corp config is not UTF-8")
}

fn read_local_body(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut body = String::new();
    std::fs::File::open(path)?
        .take(MAX_CORP_CONFIG_BYTES as u64 + 1)
        .read_to_string(&mut body)?;
    if body.len() > MAX_CORP_CONFIG_BYTES {
        return Err(std::io::Error::other(too_large()));
    }
    Ok(body)
}

fn too_large() -> anyhow::Error {
    anyhow::anyhow!("corp config is larger than {} MB", MAX_CORP_CONFIG_BYTES / 1024 / 1024)
}

fn has_scheme_authority_prefix(value: &str, scheme: &str) -> bool {
    let prefix = format!("{scheme}://");
    value
        .get(..prefix.len())
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(&prefix))
}

/// Validate that a string is valid corp TOML (parseable as SettingsFile).
pub fn validate_corp_toml(content: &str) -> Result<SettingsFile> {
    let file: SettingsFile = toml::from_str(content).context("invalid corp TOML")?;
    crate::environment::validate_corporate_catalog_sources(&file).map_err(anyhow::Error::msg)?;
    super::loader::reject_retired_ai_setting_ids_in_content("corp TOML", content).map_err(anyhow::Error::msg)?;
    Ok(file)
}

/// Parse refresh_policy from corp TOML content.
/// Returns DEFAULT_REFRESH_INTERVAL_HOURS if not present or unparseable.
pub fn parse_refresh_interval(content: &str) -> u32 {
    if let Ok(table) = content.parse::<toml::Table>() {
        if let Some(toml::Value::String(policy)) = table.get("refresh_policy") {
            let Some(hours) = policy.strip_suffix('h') else {
                return DEFAULT_REFRESH_INTERVAL_HOURS;
            };
            if let Ok(hours) = hours.parse::<u32>() {
                return hours;
            }
        }
    }
    DEFAULT_REFRESH_INTERVAL_HOURS
}

/// Install corp config: write to ~/.capsem/corp.toml + corp-source.json.
pub fn install_corp_config(capsem_dir: &Path, content: &str, source: &CorpSource) -> Result<()> {
    std::fs::create_dir_all(capsem_dir).context("cannot create ~/.capsem")?;

    let corp_path = capsem_dir.join("corp.toml");
    atomic_write_private(&corp_path, content.as_bytes()).context("cannot write corp.toml")?;
    info!(path = %corp_path.display(), "installed corp config");

    write_corp_source(capsem_dir, source)
}

/// Read corp source metadata (returns None if no corp-source.json).
pub fn read_corp_source(capsem_dir: &Path) -> Option<CorpSource> {
    let path = capsem_dir.join("corp-source.json");
    let content = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&content).ok()
}

/// A fetched update of the installed corp config, not yet written.
#[derive(Debug)]
pub struct CorpRefresh {
    /// The installation this was fetched for.
    replaces: CorpSource,
    source: CorpSource,
    /// `None` when the server said the config has not changed.
    content: Option<String>,
}

/// Fetch the corp config again if it came from a URL and its interval passed.
///
/// Writes nothing, so callers need no lock while the source answers. Uses a
/// conditional GET with If-None-Match (ETag) to avoid unnecessary downloads.
/// Errors are logged, and the installed config stays.
pub async fn fetch_corp_refresh(capsem_dir: &Path) -> Option<CorpRefresh> {
    let installed = read_corp_source(capsem_dir)?;
    let url = installed.url.clone()?; // None: provisioned from inline TOML
    if installed.refresh_interval_hours == 0 {
        return None; // Refresh disabled
    }
    let age_secs = now_secs().saturating_sub(installed.fetched_at);
    if age_secs < u64::from(installed.refresh_interval_hours) * 3600 {
        return None; // Not stale yet
    }

    info!(url = %url, age_hours = age_secs / 3600, "corp config stale, refreshing");
    match fetch_if_changed(&url, installed.etag.as_deref()).await {
        Ok(Some((body, etag))) => Some(CorpRefresh {
            source: fetched_source(&url, &body, etag),
            replaces: installed,
            content: Some(body),
        }),
        Ok(None) => Some(CorpRefresh {
            source: CorpSource {
                fetched_at: now_secs(),
                ..installed.clone()
            },
            replaces: installed,
            content: None,
        }),
        Err(error) => {
            warn!(error = %error, "corp config refresh failed, keeping the installed config");
            None
        }
    }
}

/// Write a fetched update, unless the config was changed while it was fetched.
/// The caller holds whatever lock keeps other corp config writers out.
pub fn install_corp_refresh(capsem_dir: &Path, refresh: CorpRefresh) -> Result<()> {
    if read_corp_source(capsem_dir).as_ref() != Some(&refresh.replaces) {
        info!("corp config changed during its refresh, keeping the newer one");
        return Ok(());
    }
    match refresh.content {
        Some(content) => install_corp_config(capsem_dir, &content, &refresh.source),
        None => write_corp_source(capsem_dir, &refresh.source),
    }
}

/// Provision corp config from a URL: fetch, validate, install.
/// Convenience wrapper combining fetch + install for the service API.
pub async fn provision_from_source(capsem_dir: &Path, source_url: &str) -> Result<()> {
    let (body, etag) = fetch_corp_config(source_url).await?;
    let source = fetched_source(source_url, &body, etag);
    install_corp_config(capsem_dir, &body, &source)
}

fn fetched_source(url: &str, body: &str, etag: Option<String>) -> CorpSource {
    CorpSource {
        url: Some(url.to_string()),
        file_path: None,
        fetched_at: now_secs(),
        etag,
        content_hash: capsem_crypto::blake3::hash(body.as_bytes()).to_hex().to_string(),
        refresh_interval_hours: parse_refresh_interval(body),
    }
}

/// Install corp config from inline TOML content (no URL fetch).
/// Convenience wrapper for the service API.
pub fn install_inline_corp_config(capsem_dir: &Path, toml_content: &str) -> Result<()> {
    validate_corp_toml(toml_content)?;
    let content_hash = capsem_crypto::blake3::hash(toml_content.as_bytes())
        .to_hex()
        .to_string();
    let cs = CorpSource {
        url: None,
        file_path: None,
        fetched_at: now_secs(),
        etag: None,
        content_hash,
        refresh_interval_hours: parse_refresh_interval(toml_content),
    };
    install_corp_config(capsem_dir, toml_content, &cs)
}

/// Write just the corp-source.json.
fn write_corp_source(capsem_dir: &Path, source: &CorpSource) -> Result<()> {
    let path = capsem_dir.join("corp-source.json");
    let json = serde_json::to_string_pretty(source).context("cannot serialize corp source")?;
    atomic_write_private(&path, json.as_bytes()).context("cannot write corp-source.json")
}

#[cfg(test)]
mod tests;
