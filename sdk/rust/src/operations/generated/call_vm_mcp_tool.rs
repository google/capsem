// Generated from sdk/specification/openapi.json. Do not edit.
use crate::transport::{CallOptions, Request, Transport};

#[derive(Debug, Clone, serde::Deserialize)]
pub struct CallVmMcpToolParams {
    pub id: String,
    pub server_id: String,
    pub tool_id: String,
    pub body: capsem_api::Value,
}

pub async fn call_vm_mcp_tool(
    transport: &Transport,
    input: &CallVmMcpToolParams,
    options: CallOptions,
) -> crate::Result<capsem_api::Value> {
    let path_id = input.id.to_string();
    let path_server_id = input.server_id.to_string();
    let path_tool_id = input.tool_id.to_string();
    let request = Request {
        parameters: &[
            ("id", path_id.as_str()),
            ("server_id", path_server_id.as_str()),
            ("tool_id", path_tool_id.as_str()),
        ],
        body: Some(serde_json::to_vec(&input.body)?),
        options,
        ..Default::default()
    };
    let bytes = transport
        .request(
            reqwest::Method::POST,
            "/vms/{id}/mcps/{server_id}/tools/{tool_id}/call",
            request,
        )
        .await?;
    Ok(serde_json::from_slice(&bytes)?)
}
