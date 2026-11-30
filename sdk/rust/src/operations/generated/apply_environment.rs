// Generated from sdk/specification/openapi.json. Do not edit.
use std::time::Duration;

use crate::transport::{CallOptions, Request, Transport};

#[derive(Debug, Clone, serde::Deserialize)]
pub struct ApplyEnvironmentParams {
    pub id: String,
    pub preview: Option<bool>,
    pub body: capsem_api::EnvironmentApplyIntent,
}

pub async fn apply_environment(
    transport: &Transport,
    input: &ApplyEnvironmentParams,
    options: CallOptions,
) -> crate::Result<capsem_api::EnvironmentApplyResponse> {
    let options = CallOptions {
        timeout: Some(
            options
                .timeout
                .unwrap_or_else(|| transport.timeout().max(Duration::from_millis(1020000))),
        ),
    };
    let mut query = vec![];
    if let Some(value) = &input.preview {
        query.push(("preview", value.to_string()));
    }
    let path_id = input.id.to_string();
    let request = Request {
        parameters: &[("id", path_id.as_str())],
        query: &query,
        body: Some(serde_json::to_vec(&input.body)?),
        options,
        ..Default::default()
    };
    let bytes = transport
        .request(reqwest::Method::POST, "/environments/{id}/apply", request)
        .await?;
    Ok(serde_json::from_slice(&bytes)?)
}
