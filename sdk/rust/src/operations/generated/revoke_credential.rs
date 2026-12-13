// Generated from sdk/specification/openapi.json. Do not edit.
use crate::transport::{CallOptions, Request, Transport};

#[derive(Debug, Clone, serde::Deserialize)]
pub struct RevokeCredentialParams {
    pub id: String,
}

pub async fn revoke_credential(
    transport: &Transport,
    input: &RevokeCredentialParams,
    options: CallOptions,
) -> crate::Result<capsem_api::CredentialBindingResponse> {
    let path_id = input.id.to_string();
    let request = Request {
        parameters: &[("id", path_id.as_str())],
        options,
        ..Default::default()
    };
    let bytes = transport
        .request(reqwest::Method::DELETE, "/credentials/{id}", request)
        .await?;
    Ok(serde_json::from_slice(&bytes)?)
}
