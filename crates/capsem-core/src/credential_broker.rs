use std::borrow::Cow;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use capsem_credentials::HttpCredentialPlacement;
pub use capsem_credentials::{
    broker_reference_replay_available, credential_store_account, credential_store_status,
    hydrate_credential_runtime_cache_from_durable_store, is_broker_reference, resolve_broker_reference_for_provider,
    CredentialProvider, CredentialStore, CredentialStoreStatus, STORE_PATH_ENV,
};
use capsem_crypto::secrets::Zeroizing;
use capsem_logger::{credential_reference, DbWriter, SubstitutionEvent};
use capsem_proto::credential_reference::is_http_credential_reference;

use crate::net::ai_traffic::provider::ProviderKind;
use crate::net::policy_config::SecurityRuleSet;

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialObservation {
    pub provider: CredentialProvider,
    pub raw_value: String,
    pub source: String,
    pub event_type: Option<String>,
    pub trace_id: Option<String>,
    pub context_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialInjection {
    pub provider: Option<CredentialProvider>,
    pub credential_ref: String,
    pub source: String,
    pub event_type: Option<String>,
    pub trace_id: Option<String>,
    pub context_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokeredCredential {
    pub provider: CredentialProvider,
    pub credential_ref: String,
    pub store_account: String,
    pub newly_captured: bool,
}

impl CredentialObservation {
    pub fn credential_ref(&self) -> String {
        credential_reference(self.provider.as_str(), &self.raw_value)
    }

    pub fn redacted_event(&self, outcome: &str) -> SubstitutionEvent {
        SubstitutionEvent {
            event_id: None,
            timestamp: std::time::SystemTime::now(),
            material_class: "credential".to_string(),
            source: self.source.clone(),
            event_type: self.event_type.clone(),
            algorithm: "blake3".to_string(),
            substitution_ref: self.credential_ref(),
            outcome: outcome.to_string(),
            provider: Some(self.provider.as_str().to_string()),
            confidence: None,
            trace_id: self.trace_id.clone(),
            context_json: self.context_json.clone(),
        }
    }
}

impl CredentialInjection {
    pub fn redacted_event(&self, outcome: &str) -> SubstitutionEvent {
        let algorithm = if capsem_proto::credential_reference::is_http_credential_reference(&self.credential_ref) {
            "random"
        } else {
            "blake3"
        };
        SubstitutionEvent {
            event_id: None,
            timestamp: std::time::SystemTime::now(),
            material_class: "credential".to_string(),
            source: self.source.clone(),
            event_type: self.event_type.clone(),
            algorithm: algorithm.to_string(),
            substitution_ref: self.credential_ref.clone(),
            outcome: outcome.to_string(),
            provider: self.provider.map(|provider| provider.as_str().to_string()),
            confidence: None,
            trace_id: self.trace_id.clone(),
            context_json: self.context_json.clone(),
        }
    }
}

pub fn broker_observed_credential(observation: &CredentialObservation) -> Result<BrokeredCredential, String> {
    let credential_ref = observation.credential_ref();
    let store_account = credential_store_account(observation.provider, &credential_ref);
    let newly_captured =
        CredentialStore::global().capture(observation.provider, &credential_ref, &observation.raw_value)?;
    Ok(BrokeredCredential {
        provider: observation.provider,
        credential_ref,
        store_account,
        newly_captured,
    })
}

pub fn detect_http_credential(domain: &str, header_name: &str, header_value: &[u8]) -> Option<CredentialObservation> {
    detect_http_credential_with_provider(domain, None, header_name, header_value)
}

pub fn detect_http_credential_with_provider(
    domain: &str,
    ai_provider: Option<ProviderKind>,
    header_name: &str,
    header_value: &[u8],
) -> Option<CredentialObservation> {
    if !credential_header(header_name) {
        return None;
    }
    let value = std::str::from_utf8(header_value).ok()?.trim();
    if value.is_empty() {
        return None;
    }
    if header_broker_reference(value).is_some() {
        return None;
    }
    let raw = bearer_value(value).unwrap_or(value).trim();
    if let Some(token_provider) = known_token_provider(raw) {
        if credential_provider_for_request(domain, ai_provider) != Some(token_provider) {
            return None;
        }
    }
    let provider = provider_for_token(domain, header_name, raw)
        .or_else(|| provider_for_header_hint(domain, ai_provider, header_name, raw))?;
    Some(CredentialObservation {
        provider,
        raw_value: raw.to_string(),
        source: format!("http.header.{}", header_name.to_ascii_lowercase()),
        event_type: Some("http.request".to_string()),
        trace_id: None,
        context_json: Some(format!(
            r#"{{"domain":"{}","header":"{}"}}"#,
            json_escape(domain),
            json_escape(header_name)
        )),
    })
}

fn provider_for_header_hint(
    domain: &str,
    ai_provider: Option<ProviderKind>,
    header_name: &str,
    raw: &str,
) -> Option<CredentialProvider> {
    if raw.is_empty() {
        return None;
    }
    let header = header_name.to_ascii_lowercase();
    let credential_header = matches!(
        header.as_str(),
        "authorization" | "x-api-key" | "x-goog-api-key" | "api-key" | "apikey"
    );
    credential_header
        .then(|| credential_provider_for_request(domain, ai_provider))
        .flatten()
}

fn credential_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "authorization" | "x-api-key" | "x-goog-api-key" | "api-key" | "apikey" | "access_token" | "refresh_token"
    ) || name.ends_with("_token")
        || name.ends_with("token")
}

pub fn detect_http_body_credentials(
    domain: &str,
    path: &str,
    direction: &str,
    body: &[u8],
) -> Vec<CredentialObservation> {
    let Ok(text) = std::str::from_utf8(body) else {
        return Vec::new();
    };

    let mut found = Vec::new();
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(text) {
        collect_json_credentials(domain, path, direction, "$", &json, &mut found);
        return found;
    }

    collect_form_credentials(domain, path, direction, text, &mut found);
    found
}

/// Test the runtime substitution grammar without resolving stored credentials
/// or constructing observations. Used to refuse forwarding opaque references
/// when the broker has not requested substitution.
pub(crate) fn has_brokered_http_references(headers: &http::HeaderMap, query: Option<&str>) -> bool {
    headers
        .values()
        .any(|value| value.to_str().ok().and_then(header_broker_reference).is_some())
        || query.is_some_and(|query| {
            query.split('&').any(|part| {
                part.split_once('=')
                    .is_some_and(|(_, value)| percent_decode(value).is_ok_and(|decoded| is_broker_reference(&decoded)))
            })
        })
}

pub fn detect_brokered_http_references(
    domain: &str,
    ai_provider: Option<ProviderKind>,
    headers: &http::HeaderMap,
    query: Option<&str>,
    trace_id: Option<String>,
) -> Vec<CredentialInjection> {
    let mut found = Vec::new();
    let provider_hint = credential_provider_for_request(domain, ai_provider);
    for (name, value) in headers.iter() {
        let Some(reference) = value
            .to_str()
            .ok()
            .and_then(|value| header_broker_reference(value).map(Cow::into_owned))
        else {
            continue;
        };
        found.push(CredentialInjection {
            provider: provider_hint.or_else(|| provider_for_stored_reference(&reference)),
            credential_ref: reference,
            source: format!("http.header.{}", name.as_str().to_ascii_lowercase()),
            event_type: Some("http.request".to_string()),
            trace_id: trace_id.clone(),
            context_json: Some(format!(
                r#"{{"domain":"{}","header":"{}"}}"#,
                json_escape(domain),
                json_escape(name.as_str())
            )),
        });
    }
    if let Some(query) = query {
        collect_query_brokered_references(domain, provider_hint, query, trace_id, &mut found);
    }
    found
}

pub fn is_http_body_credential_candidate(domain: &str, path: &str) -> bool {
    (host_is_or_under(domain, "googleapis.com") && (path.contains("/token") || path.contains("oauth")))
        || (host_is_or_under(domain, "github.com") && path.contains("oauth"))
        || (is_local_oauth_fixture_domain(domain)
            && (path.contains("/token") || path.contains("oauth") || path.contains("/credential/response")))
}

pub fn substitute_credential_value(provider: CredentialProvider, raw_value: &str) -> String {
    credential_reference(provider.as_str(), raw_value)
}

pub fn redact_observed_credentials_in_bytes(bytes: &[u8], observations: &[CredentialObservation]) -> Vec<u8> {
    match std::str::from_utf8(bytes) {
        Ok(text) if !observations.is_empty() => redact_observed_credentials_in_text(text, observations).into_bytes(),
        _ => bytes.to_vec(),
    }
}

/// Shortest observed value that is rewritten wherever it appears.
///
/// Redaction is a substring rewrite across stored headers and bodies, so a
/// short value rewrites every word it happens to spell. Local-model tools send
/// placeholders (`ollama launch` sends `ollama`; `EMPTY`, `lm-studio`,
/// `sk-1234`), and a guest can send any word it wants scrubbed from the
/// ledger. Every brokered provider key and OAuth token is far longer than
/// this, so the floor costs no secret and keeps the stored bodies true to what
/// left the VM. A shorter value is still observed, referenced and brokered.
pub const MIN_REDACTED_CREDENTIAL_LEN: usize = 12;

/// Replace each observed credential in `text`, raw or percent-encoded, with its
/// `credential:blake3:` reference. Values under [`MIN_REDACTED_CREDENTIAL_LEN`]
/// are left in place.
pub fn redact_observed_credentials_in_text(text: &str, observations: &[CredentialObservation]) -> String {
    let mut redacted = text.to_string();
    for observation in observations {
        if observation.raw_value.len() < MIN_REDACTED_CREDENTIAL_LEN {
            continue;
        }
        redacted = redacted.replace(&observation.raw_value, &observation.credential_ref());
        let encoded = percent_encode_query_value(&observation.raw_value);
        if encoded != observation.raw_value {
            redacted = redacted.replace(&encoded, &observation.credential_ref());
        }
    }
    redacted
}

pub async fn log_brokered_injections(db: &DbWriter, rules: &SecurityRuleSet, injections: Vec<CredentialInjection>) {
    for injection in injections {
        crate::security_engine::emit_substitution_security_write_and_rules(
            db,
            rules,
            injection.redacted_event("injected"),
        )
        .await;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokeredUpstreamCredentials {
    pub credential_ref: Option<String>,
    pub query: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct CredentialResponseRewrite {
    pub credential_ref: String,
    pub raw_value: String,
}

impl std::fmt::Debug for CredentialResponseRewrite {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CredentialResponseRewrite")
            .field("credential_ref", &self.credential_ref)
            .field("raw_value", &"<redacted>")
            .finish()
    }
}

pub fn substitute_brokered_upstream_credentials(
    domain: &str,
    ai_provider: Option<ProviderKind>,
    headers: &mut http::HeaderMap,
    query: Option<&str>,
) -> Result<BrokeredUpstreamCredentials, String> {
    let provider = credential_provider_for_request(domain, ai_provider);
    validate_credential_slots(provider, headers, query)?;
    substitute_credentials(headers, query, |reference, _| {
        if is_http_credential_reference(reference) {
            return Err("HTTP credential request requires sandbox authorization".into());
        }
        resolve_broker_reference(provider, reference)
    })
}

pub struct HttpCredentialAuthority<'a> {
    pub store: &'a CredentialStore,
    pub origin: &'a reqwest::Url,
    pub approved: &'a [uuid::Uuid],
}

pub fn substitute_scoped_upstream_credentials(
    headers: &mut http::HeaderMap,
    query: Option<&str>,
    authority: Option<&HttpCredentialAuthority<'_>>,
) -> Result<BrokeredUpstreamCredentials, String> {
    substitute_credentials(headers, query, |reference, placement| {
        if !is_http_credential_reference(reference) {
            return Err("credential reference requires an explicit HTTP binding".into());
        }
        let authority = authority.ok_or("HTTP credential request requires sandbox authorization")?;
        authority
            .store
            .resolve_http(authority.approved, reference, authority.origin, &placement)?
            .map(|secret| secret.as_str().to_owned())
            .ok_or_else(|| "HTTP credential is not approved for this sandbox, origin or placement".into())
    })
}

fn substitute_credentials(
    headers: &mut http::HeaderMap,
    query: Option<&str>,
    resolve: impl Fn(&str, HttpCredentialPlacement) -> Result<String, String>,
) -> Result<BrokeredUpstreamCredentials, String> {
    let mut credential_ref = None;

    for (name, value) in headers.iter_mut() {
        let Ok(text) = value.to_str() else {
            continue;
        };
        let resolve_header =
            |reference: &str| resolve(reference, HttpCredentialPlacement::Header(name.as_str().to_owned()));
        let Some(substitution) = substitute_brokered_header_value(text, resolve_header, &mut credential_ref)? else {
            continue;
        };
        let mut materialized = http::header::HeaderValue::from_str(&substitution)
            .map_err(|e| format!("stored credential is not valid header value: {e}"))?;
        materialized.set_sensitive(true);
        *value = materialized;
    }

    let query = query
        .map(|query| substitute_brokered_query(query, resolve, &mut credential_ref))
        .transpose()?;

    Ok(BrokeredUpstreamCredentials { credential_ref, query })
}

fn substitute_brokered_header_value(
    value: &str,
    resolve: impl Fn(&str) -> Result<String, String>,
    credential_ref: &mut Option<String>,
) -> Result<Option<String>, String> {
    let trimmed = value.trim();
    if is_broker_reference(trimmed) {
        let raw = resolve(trimmed)?;
        if credential_ref.is_none() {
            *credential_ref = Some(trimmed.to_string());
        }
        return Ok(Some(raw));
    }
    if let Some(reference) = bearer_value(trimmed).filter(|reference| is_broker_reference(reference)) {
        let raw = resolve(reference)?;
        if credential_ref.is_none() {
            *credential_ref = Some(reference.to_string());
        }
        let prefix = if trimmed.starts_with("bearer ") {
            "bearer "
        } else {
            "Bearer "
        };
        return Ok(Some(format!("{prefix}{raw}")));
    }
    if let Some(userinfo) = basic_userinfo(trimmed) {
        if let Some((username, reference)) = userinfo.split_once(':') {
            if is_broker_reference(reference) && !is_http_credential_reference(reference) {
                return Err("Basic credential references require an explicit HTTP binding".into());
            }
            if is_http_credential_reference(reference) {
                let raw = resolve(reference)?;
                if credential_ref.is_none() {
                    *credential_ref = Some(reference.to_owned());
                }
                let materialized = Zeroizing::new(format!("{username}:{raw}"));
                return Ok(Some(format!("Basic {}", BASE64.encode(materialized.as_bytes()))));
            }
        }
    }
    Ok(None)
}

fn substitute_brokered_query(
    query: &str,
    resolve: impl Fn(&str, HttpCredentialPlacement) -> Result<String, String>,
    credential_ref: &mut Option<String>,
) -> Result<String, String> {
    let mut changed = false;
    let mut parts = Vec::new();
    for part in query.split('&') {
        let Some((name, value)) = part.split_once('=') else {
            parts.push(part.to_string());
            continue;
        };
        let decoded = percent_decode(value)?;
        if is_broker_reference(&decoded) {
            let raw = resolve(&decoded, HttpCredentialPlacement::Query(percent_decode(name)?))?;
            if credential_ref.is_none() {
                *credential_ref = Some(decoded);
            }
            parts.push(format!("{name}={}", percent_encode_query_value(&raw)));
            changed = true;
        } else {
            parts.push(part.to_string());
        }
    }

    if changed {
        Ok(parts.join("&"))
    } else {
        Ok(query.to_string())
    }
}

fn validate_credential_slots(
    provider_hint: Option<CredentialProvider>,
    headers: &http::HeaderMap,
    query: Option<&str>,
) -> Result<(), String> {
    for (name, value) in headers {
        let text = value
            .to_str()
            .map_err(|e| format!("broker reference header is not UTF-8: {e}"))?;
        if header_broker_reference(text).is_some_and(|reference| !is_http_credential_reference(&reference))
            && !credential_header_slot(provider_hint, name.as_str())
        {
            return Err(format!(
                "credential broker reference is not in an approved credential slot for {}",
                name.as_str()
            ));
        }
    }
    for part in query.unwrap_or_default().split('&') {
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        let decoded = percent_decode(value)?;
        if is_broker_reference(&decoded)
            && !is_http_credential_reference(&decoded)
            && !credential_query_slot(provider_hint, name)
        {
            return Err(format!(
                "credential broker reference is not in an approved credential slot for query parameter {name}"
            ));
        }
    }
    Ok(())
}

fn credential_header_slot(provider: Option<CredentialProvider>, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    match provider {
        Some(CredentialProvider::Anthropic) => matches!(name.as_str(), "authorization" | "x-api-key"),
        Some(CredentialProvider::Google) => matches!(name.as_str(), "authorization" | "x-goog-api-key"),
        Some(CredentialProvider::OpenAi) => matches!(name.as_str(), "authorization" | "api-key"),
        Some(CredentialProvider::Github) => name == "authorization",
        Some(CredentialProvider::Mcp) | None => false,
    }
}

fn credential_query_slot(provider: Option<CredentialProvider>, name: &str) -> bool {
    match provider {
        Some(CredentialProvider::Google) => matches!(name, "key" | "access_token"),
        Some(CredentialProvider::Github) => name == "access_token",
        _ => false,
    }
}

fn resolve_broker_reference(provider_hint: Option<CredentialProvider>, credential_ref: &str) -> Result<String, String> {
    // A brokered reference may only be dereferenced to raw plaintext when the
    // request's destination binds to the credential's owning provider. Without
    // that binding -- an unknown or attacker-controlled domain, where
    // `credential_provider_for_request` yields None -- refuse. The previous
    // all-provider fallback let a guest send any provider's reference to an
    // arbitrary upstream and have the host hand back the real secret.
    let Some(provider) = provider_hint else {
        return Err("credential broker reference has no provider binding for this destination".to_string());
    };
    match resolve_broker_reference_for_provider(provider, credential_ref) {
        Ok(Some(raw)) => Ok(raw),
        _ => Err("credential broker reference could not be resolved".to_string()),
    }
}

fn provider_for_stored_reference(credential_ref: &str) -> Option<CredentialProvider> {
    CredentialProvider::all().iter().copied().find(|provider| {
        resolve_broker_reference_for_provider(*provider, credential_ref)
            .ok()
            .flatten()
            .is_some()
    })
}

fn collect_query_brokered_references(
    domain: &str,
    provider_hint: Option<CredentialProvider>,
    query: &str,
    trace_id: Option<String>,
    out: &mut Vec<CredentialInjection>,
) {
    for part in query.split('&') {
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        let Ok(decoded) = percent_decode(value) else {
            continue;
        };
        if !is_broker_reference(&decoded) {
            continue;
        }
        out.push(CredentialInjection {
            provider: provider_hint.or_else(|| provider_for_stored_reference(&decoded)),
            credential_ref: decoded,
            source: format!("http.query.{name}"),
            event_type: Some("http.request".to_string()),
            trace_id: trace_id.clone(),
            context_json: Some(format!(
                r#"{{"domain":"{}","query_key":"{}"}}"#,
                json_escape(domain),
                json_escape(name)
            )),
        });
    }
}

pub(crate) fn credential_provider_for_request(
    domain: &str,
    ai_provider: Option<ProviderKind>,
) -> Option<CredentialProvider> {
    match ai_provider {
        Some(ProviderKind::Anthropic) => Some(CredentialProvider::Anthropic),
        Some(ProviderKind::Google) => Some(CredentialProvider::Google),
        Some(ProviderKind::OpenAi) => Some(CredentialProvider::OpenAi),
        Some(ProviderKind::Ollama | ProviderKind::Unknown) => None,
        None if host_is_or_under(domain, "anthropic.com") || host_is_or_under(domain, "claude.com") => {
            Some(CredentialProvider::Anthropic)
        }
        None if host_is_or_under(domain, "googleapis.com") => Some(CredentialProvider::Google),
        None if host_is_or_under(domain, "openai.com") => Some(CredentialProvider::OpenAi),
        None if host_is_or_under(domain, "github.com") => Some(CredentialProvider::Github),
        None => None,
    }
}

/// True when `domain` is `suffix` or a subdomain of it.
///
/// The match is on a label boundary: `api.openai.com` and `API.OPENAI.COM.`
/// (one trailing dot, the FQDN form) bind, `evil-openai.com`, `xopenai.com`
/// and `openai.com.evil.example` do not. Provider binding decides whether a
/// brokered reference is dereferenced into the real key, so this is the one
/// place a destination is compared against a provider domain.
fn host_is_or_under(domain: &str, suffix: &str) -> bool {
    let domain = domain.to_ascii_lowercase();
    let domain = domain.strip_suffix('.').unwrap_or(&domain);
    domain == suffix
        || domain
            .strip_suffix(suffix)
            .and_then(|prefix| prefix.strip_suffix('.'))
            .is_some_and(|prefix| !prefix.is_empty() && !prefix.ends_with('.'))
}

pub(crate) fn percent_decode(value: &str) -> Result<String, String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex =
                    std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|e| format!("invalid percent escape: {e}"))?;
                let byte = u8::from_str_radix(hex, 16).map_err(|e| format!("invalid percent escape %{hex}: {e}"))?;
                out.push(byte);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|e| format!("query value is not UTF-8: {e}"))
}

pub(crate) fn percent_encode_query_value(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn provider_for_token(domain: &str, header_name: &str, token: &str) -> Option<CredentialProvider> {
    let header = header_name.to_ascii_lowercase();
    if let Some(provider) = known_token_provider(token) {
        return (credential_provider_for_request(domain, None) == Some(provider)).then_some(provider);
    }
    if host_is_or_under(domain, "github.com")
        && (header == "authorization"
            || header == "access_token"
            || header == "refresh_token"
            || header.ends_with("_token")
            || header.ends_with("token"))
    {
        return Some(CredentialProvider::Github);
    }
    None
}

fn known_token_provider(token: &str) -> Option<CredentialProvider> {
    if token.starts_with("sk-ant-") {
        Some(CredentialProvider::Anthropic)
    } else if token.starts_with("sk-") {
        Some(CredentialProvider::OpenAi)
    } else if token.starts_with("AIza") {
        Some(CredentialProvider::Google)
    } else if ["ghp_", "github_pat_", "gho_", "ghu_", "ghs_", "ghr_"]
        .iter()
        .any(|prefix| token.starts_with(prefix))
    {
        Some(CredentialProvider::Github)
    } else {
        None
    }
}

fn collect_json_credentials(
    domain: &str,
    path: &str,
    direction: &str,
    json_path: &str,
    value: &serde_json::Value,
    out: &mut Vec<CredentialObservation>,
) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                let child_path = format!("{json_path}.{key}");
                if let Some(raw) = child.as_str() {
                    if let Some(provider) = provider_for_body_field(domain, path, key, raw.trim()) {
                        out.push(CredentialObservation {
                            provider,
                            raw_value: raw.trim().to_string(),
                            source: format!("http.body.{direction}.{child_path}"),
                            event_type: Some(format!("http.{direction}")),
                            trace_id: None,
                            context_json: Some(format!(
                                r#"{{"domain":"{}","path":"{}","json_path":"{}","direction":"{}"}}"#,
                                json_escape(domain),
                                json_escape(path),
                                json_escape(&child_path),
                                json_escape(direction)
                            )),
                        });
                    }
                }
                collect_json_credentials(domain, path, direction, &child_path, child, out);
            }
        }
        serde_json::Value::Array(items) => {
            for (idx, child) in items.iter().enumerate() {
                let child_path = format!("{json_path}[{idx}]");
                collect_json_credentials(domain, path, direction, &child_path, child, out);
            }
        }
        _ => {}
    }
}

fn collect_form_credentials(
    domain: &str,
    path: &str,
    direction: &str,
    text: &str,
    out: &mut Vec<CredentialObservation>,
) {
    if !text.contains('=') {
        return;
    }
    for part in text.split('&') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let Ok(raw) = percent_decode(value) else {
            continue;
        };
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        if let Some(provider) = provider_for_body_field(domain, path, key, raw) {
            out.push(CredentialObservation {
                provider,
                raw_value: raw.to_string(),
                source: format!("http.body.{direction}.form.{key}"),
                event_type: Some(format!("http.{direction}")),
                trace_id: None,
                context_json: Some(format!(
                    r#"{{"domain":"{}","path":"{}","form_key":"{}","direction":"{}"}}"#,
                    json_escape(domain),
                    json_escape(path),
                    json_escape(key),
                    json_escape(direction)
                )),
            });
        }
    }
}

fn provider_for_body_field(domain: &str, path: &str, field_name: &str, value: &str) -> Option<CredentialProvider> {
    provider_for_oauth_field(domain, path, field_name, value).or_else(|| provider_for_token(domain, field_name, value))
}

fn provider_for_oauth_field(domain: &str, path: &str, field_name: &str, value: &str) -> Option<CredentialProvider> {
    if value.trim().is_empty() {
        return None;
    }
    let field = field_name.to_ascii_lowercase();
    if !matches!(
        field.as_str(),
        "access_token" | "refresh_token" | "id_token" | "code" | "device_code" | "client_secret"
    ) {
        return None;
    }
    if host_is_or_under(domain, "googleapis.com") && is_http_body_credential_candidate(domain, path) {
        return Some(CredentialProvider::Google);
    }
    if host_is_or_under(domain, "github.com") && is_http_body_credential_candidate(domain, path) {
        return Some(CredentialProvider::Github);
    }
    if is_local_oauth_fixture_domain(domain) && is_http_body_credential_candidate(domain, path) {
        return Some(CredentialProvider::Google);
    }
    None
}

fn is_local_oauth_fixture_domain(domain: &str) -> bool {
    matches!(domain, "127.0.0.1" | "localhost" | "::1")
}

fn bearer_value(value: &str) -> Option<&str> {
    value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer "))
}

fn header_broker_reference(value: &str) -> Option<Cow<'_, str>> {
    let trimmed = value.trim();
    if is_broker_reference(trimmed) {
        return Some(Cow::Borrowed(trimmed));
    }
    if let Some(reference) = bearer_value(trimmed).filter(|reference| is_broker_reference(reference)) {
        return Some(Cow::Borrowed(reference));
    }
    let userinfo = basic_userinfo(trimmed)?;
    let (_, reference) = userinfo.split_once(':')?;
    is_broker_reference(reference).then(|| Cow::Owned(reference.to_owned()))
}

pub(crate) fn basic_userinfo(value: &str) -> Option<Zeroizing<String>> {
    let (scheme, encoded) = value.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    String::from_utf8(BASE64.decode(encoded.trim_start()).ok()?)
        .ok()
        .map(Zeroizing::new)
}

fn json_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests;
