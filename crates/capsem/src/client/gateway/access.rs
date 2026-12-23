use super::{gateway_error, CallOptions, GatewayClient};
use anyhow::Result;
use capsem_api::{
    environments::EnvironmentListItem, AgentAccessListResponse, AgentAccessSummary, CreateAgentAccessRequest,
    VmLifecycleIntent,
};
use capsem_sdk::operations as api;

impl GatewayClient {
    pub(crate) async fn list_environments(&self) -> Result<Vec<EnvironmentListItem>> {
        let mut input = api::ListEnvironmentsParams {
            search: None,
            after: None,
            limit: None,
        };
        let mut environments = Vec::new();
        loop {
            let page = api::list_environments(self.transport().await?, &input, CallOptions::default())
                .await
                .map_err(gateway_error)?;
            environments.extend(page.environments);
            if page.next_cursor.is_none() {
                return Ok(environments);
            }
            anyhow::ensure!(page.next_cursor != input.after, "environment listing did not advance");
            input.after = page.next_cursor;
        }
    }

    /// The running owner generation, or `None` when the session is stopped.
    pub(crate) async fn live_generation(&self, id: &str) -> Result<Option<String>> {
        let input = api::GetVmReadinessParams {
            id: id.into(),
            intent: VmLifecycleIntent::Start,
        };
        let readiness = api::get_vm_readiness(self.transport().await?, &input, CallOptions::default())
            .await
            .map_err(gateway_error)?;
        anyhow::ensure!(readiness.selection.id == id, "session identity changed");
        Ok(readiness.selection.generation.filter(|_| readiness.selection.running))
    }

    pub(crate) async fn create_agent_access(&self, body: CreateAgentAccessRequest) -> Result<AgentAccessSummary> {
        let id = body.request_id.clone();
        let input = api::CreateAgentAccessParams { body };
        let response = api::create_agent_access(self.transport().await?, &input, CallOptions::default())
            .await
            .map_err(gateway_error)?;
        anyhow::ensure!(response.access.id == id, "issued access identity changed");
        Ok(response.access)
    }

    pub(crate) async fn list_agent_access(&self) -> Result<AgentAccessListResponse> {
        api::list_agent_access(self.transport().await?, CallOptions::default())
            .await
            .map_err(gateway_error)
    }

    pub(crate) async fn revoke_agent_access(&self, id: &str) -> Result<()> {
        let input = api::RevokeAgentAccessParams { id: id.into() };
        api::revoke_agent_access(self.transport().await?, &input, CallOptions::default())
            .await
            .map_err(gateway_error)?;
        Ok(())
    }
}
