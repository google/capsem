use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const MAX_CREDENTIAL_VALUE_BYTES: usize = 64 * 1024;
pub const MAX_CREDENTIAL_FIELD_BYTES: usize = 4 * 1024;
pub const MAX_CREDENTIAL_HEADERS: usize = 256;
pub const MAX_CREDENTIAL_ERROR_BYTES: usize = 4 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyHeader {
    pub name: String,
    #[serde(with = "serde_bytes")]
    pub value: Vec<u8>,
}

impl std::fmt::Debug for ProxyHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyHeader")
            .field("name", &self.name)
            .field("length", &self.value.len())
            .finish()
    }
}

impl ProxyHeader {
    pub fn new(name: impl Into<String>, value: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            value,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyCredentialRequest {
    pub request_id: u64,
    pub domain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https_port: Option<u16>,
    pub headers: Vec<ProxyHeader>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

impl std::fmt::Debug for ProxyCredentialRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyCredentialRequest")
            .field("request_id", &self.request_id)
            .field("domain", &self.domain)
            .field("https_port", &self.https_port)
            .finish_non_exhaustive()
    }
}

impl ProxyCredentialRequest {
    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    pub fn validate(&self) -> Result<(), ProxyCredentialProtocolError> {
        if self.request_id == 0 {
            return Err(ProxyCredentialProtocolError::ZeroRequestId);
        }
        bounded(&self.domain, MAX_CREDENTIAL_FIELD_BYTES)?;
        if self.headers.len() > MAX_CREDENTIAL_HEADERS {
            return Err(ProxyCredentialProtocolError::TooManyHeaders);
        }
        for header in &self.headers {
            bounded(&header.name, MAX_CREDENTIAL_FIELD_BYTES)?;
            if header.value.len() > MAX_CREDENTIAL_VALUE_BYTES {
                return Err(ProxyCredentialProtocolError::FieldTooLong);
            }
        }
        bounded_optional(&self.query, MAX_CREDENTIAL_VALUE_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyCredentialResponse {
    Substituted {
        request_id: u64,
        headers: Vec<ProxyHeader>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        credential_ref: Option<String>,
    },
    Rejected {
        request_id: u64,
        error: String,
    },
}

impl ProxyCredentialResponse {
    pub const fn request_id(&self) -> u64 {
        match self {
            Self::Substituted { request_id, .. } | Self::Rejected { request_id, .. } => *request_id,
        }
    }

    pub fn rejected(request_id: u64, error: impl Into<String>) -> Result<Self, ProxyCredentialProtocolError> {
        if request_id == 0 {
            return Err(ProxyCredentialProtocolError::ZeroRequestId);
        }
        let error = error.into();
        bounded(&error, MAX_CREDENTIAL_ERROR_BYTES)?;
        Ok(Self::Rejected { request_id, error })
    }
}

fn bounded(value: &str, limit: usize) -> Result<(), ProxyCredentialProtocolError> {
    if value.len() > limit {
        Err(ProxyCredentialProtocolError::FieldTooLong)
    } else {
        Ok(())
    }
}

fn bounded_optional(value: &Option<String>, limit: usize) -> Result<(), ProxyCredentialProtocolError> {
    match value {
        Some(value) => bounded(value, limit),
        None => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ProxyCredentialProtocolError {
    #[error("proxy credential request id must not be zero")]
    ZeroRequestId,
    #[error("proxy credential field exceeds its bound")]
    FieldTooLong,
    #[error("proxy credential request has too many headers")]
    TooManyHeaders,
}

#[cfg(test)]
mod tests;
