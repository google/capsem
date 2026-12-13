// Generated from sdk/specification/openapi.json. Do not edit.
use crate::transport::{CallOptions, Request, Transport};

#[derive(Debug, Clone, serde::Deserialize)]
pub struct BeginCredentialLoginParams {
    pub id: String,
    pub body: capsem_api::CredentialLoginRequest,
}

pub async fn begin_credential_login(
    transport: &Transport,
    input: &BeginCredentialLoginParams,
    options: CallOptions,
) -> crate::Result<capsem_api::CredentialLoginStarted> {
    let path_id = input.id.to_string();
    let request = Request {
        parameters: &[("id", path_id.as_str())],
        body: Some(serde_json::to_vec(&input.body)?),
        options,
        ..Default::default()
    };
    let bytes = transport
        .request(reqwest::Method::POST, "/vms/{id}/credentials/login", request)
        .await?;
    Ok(serde_json::from_slice(&bytes)?)
}
