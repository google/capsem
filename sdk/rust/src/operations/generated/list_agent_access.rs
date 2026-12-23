// Generated from sdk/specification/openapi.json. Do not edit.
use crate::transport::{CallOptions, Request, Transport};

pub async fn list_agent_access(
    transport: &Transport,
    options: CallOptions,
) -> crate::Result<capsem_api::AgentAccessListResponse> {
    let request = Request {
        options,
        ..Default::default()
    };
    let bytes = transport
        .request(reqwest::Method::GET, "/agent-access/list", request)
        .await?;
    Ok(serde_json::from_slice(&bytes)?)
}
