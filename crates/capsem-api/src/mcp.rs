use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Extensible MCP arguments and results retain their native JSON shape.
pub type Value = serde_json::Value;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmMcpServerKind {
    Builtin,
    Remote,
    Sandbox,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct VmMcpServer {
    pub name: String,
    pub kind: VmMcpServerKind,
    pub enabled: bool,
    pub connected: bool,
    /// Why an enabled server is not connected, when Capsem knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub tool_count: usize,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct VmMcpServersResponse {
    pub vm_id: String,
    #[schema(format = "uuid")]
    pub owner_generation: String,
    pub servers: Vec<VmMcpServer>,
}

/// How a tool's reported definition compares with the one its allow approved.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmMcpDefinitionPin {
    /// The environment records no approved definition for this tool.
    NotRecorded,
    Approved,
    /// Calls stay blocked until the new definition is approved.
    Changed,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, ToSchema)]
pub struct VmMcpTool {
    pub namespaced_name: String,
    pub original_name: String,
    pub description: Option<String>,
    pub input_schema: serde_json::Value,
    pub annotations: Option<serde_json::Value>,
    /// Digest of the definition currently reported by this VM's MCP runtime.
    pub definition_digest: String,
    pub definition_pin: VmMcpDefinitionPin,
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct VmMcpToolsQuery {
    /// Case-insensitive match on the reported tool name or description.
    pub search: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, ToSchema)]
pub struct VmMcpToolsResponse {
    pub vm_id: String,
    #[schema(format = "uuid")]
    pub owner_generation: String,
    pub server_id: String,
    pub tools: Vec<VmMcpTool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct VmMcpRefreshResponse {
    pub vm_id: String,
    #[schema(format = "uuid")]
    pub owner_generation: String,
    pub server_id: String,
}
