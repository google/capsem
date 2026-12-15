// Generated from sdk/specification/openapi.json. Do not edit.
use crate::transport::{CallOptions, Request, Transport};

#[derive(Debug, Clone, serde::Deserialize)]
pub struct RefreshVmMcpServerParams {
    pub id: String,
    pub server_id: String,
}

pub async fn refresh_vm_mcp_server(
    transport: &Transport,
    input: &RefreshVmMcpServerParams,
    options: CallOptions,
) -> crate::Result<capsem_api::VmMcpRefreshResponse> {
    let path_id = input.id.to_string();
    let path_server_id = input.server_id.to_string();
    let request = Request {
        parameters: &[("id", path_id.as_str()), ("server_id", path_server_id.as_str())],
        options,
        ..Default::default()
    };
    let bytes = transport
        .request(reqwest::Method::POST, "/vms/{id}/mcps/{server_id}/refresh", request)
        .await?;
    Ok(serde_json::from_slice(&bytes)?)
}
