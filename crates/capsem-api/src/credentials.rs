//! Explicit host credential injection. Responses never expose material.
use capsem_proto::credential_login::LoginTicket;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CredentialStorage {
    #[default]
    File,
    Memory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum HttpCredentialPlacement {
    Header(String),
    Query(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialHttpBinding {
    pub origin: String,
    pub placement: HttpCredentialPlacement,
}

#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialInjectRequest {
    pub binding: CredentialHttpBinding,
    /// Fill the binding reserved for this scope in a pending sandbox review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(format = "uuid")]
    pub binding_id: Option<String>,
    #[schema(write_only = true)]
    pub value: String,
    #[serde(default)]
    pub storage: CredentialStorage,
}

impl std::fmt::Debug for CredentialInjectRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialInjectRequest")
            .field("binding", &self.binding)
            .field("storage", &self.storage)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialInjectResponse {
    pub credential_ref: String,
    pub storage: CredentialStorage,
    #[schema(format = "uuid")]
    pub binding_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialAccessRequest {
    /// Select an existing binding or supply the exact HTTPS binding below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(format = "uuid")]
    pub binding_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<CredentialHttpBinding>,
}

#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialRotateRequest {
    #[schema(write_only = true)]
    pub value: String,
}

impl std::fmt::Debug for CredentialRotateRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialRotateRequest").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialBindingResponse {
    #[schema(format = "uuid")]
    pub binding_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialBindingMetadata {
    #[schema(format = "uuid")]
    pub binding_id: String,
    pub binding: CredentialHttpBinding,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialInventoryResponse {
    pub bindings: Vec<CredentialBindingMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialLoginRequest {
    pub binding: CredentialHttpBinding,
    /// Fill the binding reserved for this scope in a pending sandbox review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(format = "uuid")]
    pub binding_id: Option<String>,
    #[serde(default)]
    pub storage: CredentialStorage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialLoginStarted {
    #[schema(format = "uuid")]
    pub login_id: String,
    #[schema(value_type = String)]
    pub ticket: LoginTicket,
    pub expires_in_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CredentialLoginStatus {
    Pending {
        #[schema(format = "uuid")]
        login_id: String,
    },
    Registered {
        #[schema(format = "uuid")]
        login_id: String,
        credential: CredentialInjectResponse,
    },
    Failed {
        #[schema(format = "uuid")]
        login_id: String,
    },
}

impl CredentialLoginStatus {
    pub fn login_id(&self) -> &str {
        match self {
            Self::Pending { login_id } | Self::Registered { login_id, .. } | Self::Failed { login_id } => login_id,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CredentialAccessResponse {
    Granted {
        binding: CredentialHttpBinding,
        credential_ref: String,
    },
    Review {
        request: Box<crate::EnvironmentMutationResponse>,
    },
}

impl std::fmt::Debug for CredentialAccessResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Granted { binding, .. } => f
                .debug_struct("Granted")
                .field("binding", binding)
                .finish_non_exhaustive(),
            Self::Review { request } => f.debug_struct("Review").field("request", request).finish(),
        }
    }
}

#[cfg(test)]
mod tests;
