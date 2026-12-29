use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use utoipa::ToSchema;

/// Acknowledgement returned after a VM pause or deletion completes.
#[derive(Serialize, Deserialize, Debug, Clone, ToSchema)]
pub struct VmActionResponse {
    pub success: bool,
}

/// Stop completes after the VM process exits. Persistent workspace state remains.
#[derive(Serialize, Deserialize, Debug, Clone, ToSchema)]
pub struct StopResponse {
    pub success: bool,
    pub persistent: bool,
}

/// Validate a VM name or identifier (`1..=64` ASCII `[A-Za-z0-9_-]` characters,
/// starting with an ASCII letter or digit) so service paths and gateway routes
/// enforce one rule.
pub fn validate_name(kind: &str, value: &str) -> Result<(), String> {
    let Some(first) = value.chars().next() else {
        return Err(format!("{kind} cannot be empty"));
    };
    if value.len() > 64 {
        return Err(format!("{kind} too long (max 64 characters)"));
    }
    if !first.is_ascii_alphanumeric() {
        return Err(format!("{kind} must start with a letter or digit"));
    }
    if !value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!(
            "{kind} must contain only letters, digits, hyphens, and underscores"
        ));
    }
    Ok(())
}

/// Unknown fields are refused rather than ignored.
#[derive(Serialize, Deserialize, Debug, Clone, Default, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvisionRequest {
    pub name: Option<String>,
    /// Exact approved environment revision. Inline workload overrides are refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<crate::environments::EnvironmentRevisionReference>,
    /// Allow the current saved environment's approved automatic image policy
    /// to advance the selected revision before a fresh unmanaged creation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_image_updates: bool,
    /// Start the selected environment's image when a `container` stream attaches.
    /// This invocation-only transport choice does not modify the approved revision.
    /// Requires a saved environment with an image; detached execution is the default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub attach: bool,
    /// RAM in megabytes. If absent, the service's default (12 GiB).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_mb: Option<u64>,
    /// CPU count. If absent, the service's default (4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<u32>,
    /// When true, the VM is persistent (named VMs). Ephemeral VMs are destroyed on stop.
    #[serde(default)]
    pub persistent: bool,
    /// Environment variables to inject into the guest at boot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,
    /// Sandbox to clone state from. If provided, the new sandbox's session will
    /// be cloned from this existing persistent sandbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Expected original clone-source selection. This is a precondition, never authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_source: Option<crate::VmLifecycleSelection>,
    /// Existing named networks joined atomically during provisioning.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<String>,
    /// OCI image the service pulls, stages and starts as this VM's workload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<crate::ContainerSpec>,
    /// Optional finite ownership for an unnamed ephemeral SDK session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<crate::ManagedSessionCreate>,
    /// Key-value metadata labels attached to the sandbox at creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<HashMap<String, String>>,
}

impl ProvisionRequest {
    pub fn validate_environment(&self) -> Result<(), &'static str> {
        if self.follow_image_updates && (self.environment.is_none() || self.from.is_some() || self.managed.is_some()) {
            return Err("following image updates requires a fresh unmanaged creation from a saved environment");
        }
        if let Some(expected) = &self.expected_source {
            if self.from.is_none() {
                return Err("expected source selection requires a clone source");
            }
            expected.validate()?;
        }
        if self.attach && self.environment.is_none() {
            return Err("attached environment execution requires a saved environment");
        }
        if let Some(environment) = &self.environment {
            environment.validate()?;
            if self.env.is_some() || self.container.is_some() {
                return Err("a saved environment cannot be combined with inline variables or container overrides");
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ForkRequest {
    pub name: String,
    /// Expected original source selection; the service compares it before copying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<crate::VmLifecycleSelection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Key-value metadata labels for the forked sandbox. If absent, inherits the source's labels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<HashMap<String, String>>,
}

impl ForkRequest {
    pub fn validate_expected(&self, id: &str) -> Result<(), &'static str> {
        if let Some(expected) = &self.expected {
            expected.validate_target(id)?;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, ToSchema)]
pub struct ForkResponse {
    pub id: String,
    pub name: String,
    pub size_bytes: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, ToSchema)]
pub struct ProvisionResponse {
    pub id: String,
    pub name: String,
    pub status: VmLifecycleState,
    #[serde(default)]
    pub persistent: bool,
    #[serde(default)]
    pub can_resume: bool,
    pub available_actions: Vec<VmAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<crate::ManagedSessionOwnership>,
}

impl ProvisionResponse {
    pub fn new(
        id: String,
        name: String,
        status: VmLifecycleState,
        persistent: bool,
        can_resume: bool,
        available_actions: Vec<VmAction>,
    ) -> Self {
        Self {
            id,
            name,
            status,
            persistent,
            can_resume,
            available_actions,
            ownership: None,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, ToSchema)]
pub enum VmLifecycleState {
    Running,
    Stopped,
    Suspended,
    Defunct,
    Incompatible,
}

impl std::fmt::Display for VmLifecycleState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Running => "Running",
            Self::Stopped => "Stopped",
            Self::Suspended => "Suspended",
            Self::Defunct => "Defunct",
            Self::Incompatible => "Incompatible",
        })
    }
}

impl VmLifecycleState {
    /// Only a persistent VM has somewhere to keep a checkpoint.
    pub fn available_actions(self, persistent: bool, can_resume: bool) -> Vec<VmAction> {
        match self {
            Self::Running => {
                let mut actions = vec![VmAction::Stop, VmAction::Fork, VmAction::Delete];
                if persistent && capsem_proto::warm_suspend_available() {
                    actions.insert(0, VmAction::Pause);
                }
                actions
            }
            Self::Stopped => {
                if can_resume {
                    vec![VmAction::Start, VmAction::Fork, VmAction::Delete]
                } else {
                    vec![VmAction::Fork, VmAction::Delete]
                }
            }
            Self::Suspended => {
                if can_resume && capsem_proto::warm_suspend_available() {
                    vec![VmAction::Resume, VmAction::Fork, VmAction::Delete]
                } else {
                    vec![VmAction::Fork, VmAction::Delete]
                }
            }
            Self::Defunct | Self::Incompatible => vec![VmAction::Delete],
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmAction {
    Pause,
    Stop,
    Start,
    Resume,
    Fork,
    Delete,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, ToSchema)]
pub struct StorageDiagnostics {
    pub rootfs_image_path: String,
    pub rootfs_image_logical_bytes: u64,
    pub rootfs_image_physical_bytes: u64,
    pub host_total_bytes: u64,
    pub host_free_bytes: u64,
    pub host_available_bytes: u64,
    pub guest_overlay_device: String,
    pub guest_overlay_mount: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, ToSchema)]
pub struct SessionDbStatus {
    pub ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Environment-qualified application facts for the actual live owner. Missing
/// boot/live values are unacknowledged, never inferred from a desired selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SandboxEnvironment {
    pub boot: Option<crate::environments::EnvironmentRevisionReference>,
    pub live_policy: Option<crate::environments::EnvironmentRevisionReference>,
    pub desired: crate::environments::EnvironmentRevisionReference,
    pub owner_generation: Option<String>,
    pub policy_digest: Option<String>,
    pub pending_restart: Option<bool>,
    /// Names of the environment's secrets this sandbox cannot use: approved
    /// only for another sandbox, or without a stored value. Checked at each
    /// start and each applied environment change.
    #[serde(default)]
    pub unavailable_credentials: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, ToSchema)]
pub struct SandboxInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<SandboxEnvironment>,
    /// Source app metadata captured for this session's immutable image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<crate::ImageApp>,
    /// Actionable approvals for the live generation; never a historical count.
    #[serde(default)]
    pub pending_approval_count: u32,
    /// Latest browser navigation requested by the live guest. Ephemeral and
    /// opened only by an explicit action on the attached client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_request: Option<crate::BrowserRequest>,
    /// Session terminal metadata, including while no terminal view is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<crate::TerminalSummary>,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub pid: u32,
    pub status: VmLifecycleState,
    #[serde(default)]
    pub persistent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpus: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Key-value metadata labels attached when the sandbox was created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<HashMap<String, String>>,
    /// On-disk size of the session dir in bytes. Populated for /info on
    /// persistent VMs; useful for verifying that fork produced a compact
    /// overlay and not a bloated sparse file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage: Option<StorageDiagnostics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_db: Option<SessionDbStatus>,
    /// Session summaries returned by /info when the ledger is ready.
    /// Missing summaries are accompanied by session_db readiness/error details.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai: Option<crate::VmAiInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<crate::VmNetworkInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<crate::VmFilesInfo>,
    // -- Telemetry: the session's activity totals, from its ledger's counter
    // snapshot, on /vms/list and /vms/{id}/info. Absent when the ledger is
    // not ready, never reported as zero for a ledger nobody could read. --
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_thinking_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_estimated_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_coverage: Option<crate::CostCoverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tool_calls: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_requests: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_requests: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denied_requests: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_file_events: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_call_count: Option<u64>,
    /// Short tail of `process.log` from the last failed boot. Populated
    /// only when `status == VmLifecycleState::Defunct`. Renders in `capsem list` /
    /// `capsem status` so a crashed VM tells the user *why* without
    /// requiring a separate `capsem logs <id>` round-trip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// True only when an inactive persistent VM can be started/resumed: its
    /// pinned boot assets are installed and its shape is current.
    #[serde(default)]
    pub can_resume: bool,
    /// Human-readable reason `can_resume` is false for an inactive persistent
    /// VM, e.g. a pinned boot asset that is no longer installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_blocked_reason: Option<String>,
    pub available_actions: Vec<VmAction>,
}

impl SandboxInfo {
    /// Construct with only the core fields; all telemetry fields default to None.
    pub fn new(id: String, pid: u32, status: VmLifecycleState, persistent: bool) -> Self {
        let available_actions = status.available_actions(persistent, false);
        Self {
            environment: None,
            app: None,
            terminal: None,
            pending_approval_count: 0,
            browser_request: None,
            id,
            name: None,
            pid,
            status,
            persistent,
            ram_mb: None,
            cpus: None,
            version: None,
            forked_from: None,
            description: None,
            labels: None,
            size_bytes: None,
            storage: None,
            session_db: None,
            ai: None,
            network: None,
            files: None,
            created_at: None,
            uptime_secs: None,
            total_input_tokens: None,
            total_thinking_tokens: None,
            total_output_tokens: None,
            total_estimated_cost: None,
            cost_coverage: None,
            total_tool_calls: None,
            total_requests: None,
            allowed_requests: None,
            denied_requests: None,
            total_file_events: None,
            model_call_count: None,
            last_error: None,
            can_resume: false,
            resume_blocked_reason: None,
            available_actions,
        }
    }

    pub fn refresh_available_actions(&mut self) {
        self.available_actions = self.status.available_actions(self.persistent, self.can_resume);
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, ToSchema)]
pub struct VmStatusResponse {
    #[serde(default)]
    pub pending_approval_count: u32,
    pub id: String,
    pub name: String,
    pub status: VmLifecycleState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default)]
    pub persistent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub can_resume: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage: Option<StorageDiagnostics>,
    pub available_actions: Vec<VmAction>,
}
