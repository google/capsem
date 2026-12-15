use crate::{client::Client, models, operations as api, Error, Result};

/// Register host credentials and supply their opaque references to workloads.
#[derive(Debug, Clone, Copy)]
pub struct Credentials<'a>(pub(crate) &'a Client);

impl Credentials<'_> {
    /// List operators' registered credential bindings.
    pub async fn list(&self) -> Result<models::CredentialInventoryResponse> {
        api::list_credentials(&self.0.transport, self.0.options).await
    }

    /// List bindings authorized by the sandbox's live policy.
    pub async fn list_for_vm(&self, session_id: &str) -> Result<models::CredentialInventoryResponse> {
        api::list_vm_credentials(
            &self.0.transport,
            &api::ListVmCredentialsParams {
                id: session_id.to_owned(),
            },
            self.0.options,
        )
        .await
    }

    /// Authorize one explicit credential login result from this running sandbox.
    pub async fn begin_login(
        &self,
        session_id: &str,
        binding: models::CredentialHttpBinding,
        storage: models::CredentialStorage,
    ) -> Result<models::CredentialLoginStarted> {
        api::begin_credential_login(
            &self.0.transport,
            &api::BeginCredentialLoginParams {
                id: session_id.to_owned(),
                body: models::CredentialLoginRequest {
                    binding,
                    binding_id: None,
                    storage,
                },
            },
            self.0.options,
        )
        .await
    }

    /// Read the running sandbox's latest credential login status.
    pub async fn login_status(&self, session_id: &str) -> Result<models::CredentialLoginStatus> {
        api::get_credential_login_status(
            &self.0.transport,
            &api::GetCredentialLoginStatusParams {
                id: session_id.to_owned(),
            },
            self.0.options,
        )
        .await
    }

    /// Register material for one HTTPS origin and request placement.
    pub async fn inject(
        &self,
        binding: models::CredentialHttpBinding,
        value: &str,
        storage: models::CredentialStorage,
    ) -> Result<models::CredentialInjectResponse> {
        if value.is_empty() {
            return Err(Error::InvalidInput("credential value must be nonempty"));
        }
        api::inject_credential(
            &self.0.transport,
            &api::InjectCredentialParams {
                body: models::CredentialInjectRequest {
                    binding,
                    binding_id: None,
                    value: value.to_owned(),
                    storage,
                },
            },
            self.0.options,
        )
        .await
    }

    /// Request an approved reference or obtain the sandbox's review receipt.
    pub async fn request_access(&self, session_id: &str, binding_id: &str) -> Result<models::CredentialAccessResponse> {
        api::request_credential_access(
            &self.0.transport,
            &api::RequestCredentialAccessParams {
                id: session_id.to_owned(),
                body: models::CredentialAccessRequest {
                    binding_id: Some(binding_id.to_owned()),
                    binding: None,
                },
            },
            self.0.options,
        )
        .await
    }

    /// Request a reference for an exact HTTPS origin and request placement.
    pub async fn request_access_to(
        &self,
        session_id: &str,
        binding: models::CredentialHttpBinding,
    ) -> Result<models::CredentialAccessResponse> {
        api::request_credential_access(
            &self.0.transport,
            &api::RequestCredentialAccessParams {
                id: session_id.to_owned(),
                body: models::CredentialAccessRequest {
                    binding_id: None,
                    binding: Some(binding),
                },
            },
            self.0.options,
        )
        .await
    }
}

#[cfg(test)]
mod tests;
