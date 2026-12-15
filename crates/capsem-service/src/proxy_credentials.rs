//! Trusted credential-store operations for one confined proxy capability.

use std::io;
use std::os::unix::net::UnixStream;
use std::sync::Weak;

use capsem_core::credential_broker::{CredentialStore, HttpCredentialAuthority};
use capsem_foundation::ipc_channel;
use capsem_proto::proxy_credentials::{
    ProxyCredentialRequest, ProxyCredentialResponse, ProxyHeader, MAX_CREDENTIAL_ERROR_BYTES,
};

pub(crate) struct HttpCredentialOwner {
    pub state: Weak<crate::ServiceState>,
    pub vm_id: String,
    pub generation: uuid::Uuid,
}

impl HttpCredentialOwner {
    async fn approved_bindings(&self) -> Vec<uuid::Uuid> {
        let Some(state) = self.state.upgrade() else {
            return Vec::new();
        };
        let current_revision = || {
            state
                .instances
                .lock()
                .unwrap()
                .get(&self.vm_id)
                .filter(|instance| instance.generation == self.generation && !instance.authority.grant().is_revoked())
                .and_then(|instance| instance.environment.as_ref())
                .filter(|binding| binding.acknowledged)
                .map(|binding| binding.live_policy.clone())
        };
        let Some(revision) = current_revision() else {
            return Vec::new();
        };
        let Ok(snapshot) = state
            .environments
            .load_revision(&revision.environment_id, &revision.revision_id)
            .await
        else {
            return Vec::new();
        };
        if current_revision() != Some(revision) {
            return Vec::new();
        }
        crate::environment_launch::binding_ids(&snapshot.specification, Some((&self.vm_id, self.generation)))
            .unwrap_or_default()
    }
}

pub(crate) async fn serve(stream: UnixStream, owner: Option<HttpCredentialOwner>) -> Result<(), String> {
    let (sender, receiver) =
        ipc_channel::channel_from_std::<ProxyCredentialResponse, ProxyCredentialRequest>(stream).map_err(io_string)?;
    loop {
        let request = match receiver.recv().await {
            Ok(request) => request,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(format!("receive proxy credential request: {error}")),
        };
        let request_id = request.request_id();
        let response = if let Err(error) = request.validate() {
            rejected(request_id, error.to_string())
        } else {
            let bindings = match (&owner, &request) {
                (
                    Some(owner),
                    ProxyCredentialRequest {
                        https_port: Some(_), ..
                    },
                ) => owner.approved_bindings().await,
                _ => Vec::new(),
            };
            match tokio::task::spawn_blocking(move || dispatch(request, &bindings)).await {
                Ok(Ok(response)) => response,
                Ok(Err(error)) => rejected(request_id, error),
                Err(error) => rejected(request_id, format!("credential broker task failed: {error}")),
            }
        };
        sender
            .send(response)
            .await
            .map_err(|error| format!("send proxy credential response: {error}"))?;
    }
}

fn dispatch(request: ProxyCredentialRequest, approved: &[uuid::Uuid]) -> Result<ProxyCredentialResponse, String> {
    let ProxyCredentialRequest {
        request_id,
        domain,
        https_port,
        headers,
        query,
    } = request;
    let mut headers = core_headers(headers)?;
    let origin = https_port
        .filter(|_| !approved.is_empty())
        .map(|port| credential_origin(&domain, port))
        .transpose()?;
    let authority = origin.as_ref().map(|origin| HttpCredentialAuthority {
        store: CredentialStore::global(),
        origin,
        approved,
    });
    let substituted = capsem_core::credential_broker::substitute_scoped_upstream_credentials(
        &mut headers,
        query.as_deref(),
        authority.as_ref(),
    )?;
    Ok(ProxyCredentialResponse::Substituted {
        request_id,
        headers: wire_headers(&headers),
        query: substituted.query,
        credential_ref: substituted.credential_ref,
    })
}

fn credential_origin(domain: &str, port: u16) -> Result<reqwest::Url, &'static str> {
    let host = match domain.parse::<std::net::Ipv6Addr>() {
        Ok(ip) => format!("[{ip}]"),
        Err(_) => domain.to_owned(),
    };
    let origin =
        reqwest::Url::parse(&format!("https://{host}:{port}")).map_err(|_| "invalid credential request origin")?;
    if origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.port_or_known_default() != Some(port)
    {
        return Err("invalid credential request origin");
    }
    Ok(origin)
}

fn core_headers(headers: Vec<ProxyHeader>) -> Result<http::HeaderMap, String> {
    let mut result = http::HeaderMap::new();
    for header in headers {
        let name = http::header::HeaderName::from_bytes(header.name.as_bytes())
            .map_err(|error| format!("invalid proxy credential header name: {error}"))?;
        let value = http::header::HeaderValue::from_bytes(&header.value)
            .map_err(|error| format!("invalid proxy credential header value: {error}"))?;
        result.append(name, value);
    }
    Ok(result)
}

fn wire_headers(headers: &http::HeaderMap) -> Vec<ProxyHeader> {
    headers
        .iter()
        .map(|(name, value)| ProxyHeader::new(name.as_str(), value.as_bytes().to_vec()))
        .collect()
}

fn rejected(request_id: u64, error: String) -> ProxyCredentialResponse {
    let error = truncate_utf8(error, MAX_CREDENTIAL_ERROR_BYTES);
    ProxyCredentialResponse::rejected(request_id, error).expect("request id and bounded diagnostic were validated")
}

fn truncate_utf8(mut value: String, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value;
    }
    let mut boundary = max_bytes;
    while !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    value.truncate(boundary);
    value
}

fn io_string(error: io::Error) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests;
