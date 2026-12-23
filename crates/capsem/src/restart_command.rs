//! `capsem restart`: reboot a persistent session.
use crate::client::{self, ApiResponse, GatewayClient, ProvisionResponse, SessionInfo};
use crate::route_ids::resolve_session_route_id;
use anyhow::{Context, Result};

pub(crate) async fn run(client: &GatewayClient, name: &str) -> Result<()> {
    client::validate_id(name)?;
    let session_id = resolve_session_route_id(client, name).await?;
    let info_resp: ApiResponse<SessionInfo> = client.get(&format!("/vms/{}/info", session_id)).await?;
    let info = info_resp.into_result()?;
    if !info.persistent {
        anyhow::bail!(
            "Cannot restart ephemeral session \"{}\". Only persistent sessions support restart.",
            name
        );
    }

    // Stop, then resume
    let stop_resp: ApiResponse<serde_json::Value> = client
        .post(&format!("/vms/{}/stop", session_id), &serde_json::json!({}))
        .await?;
    stop_resp
        .into_result()
        .context("failed to stop session during restart")?;
    let resp: ApiResponse<ProvisionResponse> = client
        .post(&format!("/vms/{}/resume", session_id), &serde_json::json!({}))
        .await?;
    let resumed = resp.into_result()?;
    println!("{}", resumed.id);
    Ok(())
}
