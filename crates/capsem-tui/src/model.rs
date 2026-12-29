use std::time::Duration;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppState {
    pub service: ServiceState,
    pub active_session_id: String,
    pub sessions: Vec<SessionSummary>,
    pub(crate) reserved_names: Vec<String>,
    pub update_notice: Option<UpdateNotice>,
}

impl AppState {
    pub fn active_session(&self) -> Option<&SessionSummary> {
        self.sessions
            .iter()
            .find(|session| session.id == self.active_session_id)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateNotice {
    pub kind: UpdateNoticeKind,
    pub channel_url: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateNoticeKind {
    Current,
    Available(Vec<UpdateTrack>),
    AvailableWithBlocked {
        available: Vec<UpdateTrack>,
        blocked: Vec<UpdateTrack>,
    },
    Blocked(Vec<UpdateTrack>),
    Stale,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateTrack {
    Binary,
    VmAssets,
    Images,
}

impl UpdateTrack {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::VmAssets => "assets",
            Self::Images => "images",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceState {
    pub status: ServiceStatus,
    pub latency: Duration,
    pub last_event_age: Duration,
    pub reconnect_attempt: Option<u32>,
    pub control_message: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServiceStatus {
    Online,
    Reconnecting,
    Stale,
    Offline,
    Degraded,
    Failed,
}

impl ServiceStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Reconnecting => "reconnecting",
            Self::Stale => "stale",
            Self::Offline => "offline",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionSummary {
    pub terminal: Option<capsem_sdk::models::TerminalSummary>,
    pub browser_request: Option<capsem_sdk::models::BrowserRequest>,
    pub id: String,
    pub title: String,
    pub repo_path: Option<String>,
    pub can_resume: bool,
    pub available_actions: Vec<capsem_sdk::models::VmAction>,
    pub resume_blocked_reason: Option<String>,
    pub branch: Option<String>,
    pub persistent: bool,
    pub lifecycle: SessionLifecycle,
    pub attention: Vec<Attention>,
    pub stats: SessionStats,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionLifecycle {
    Idle,
    Suspended,
    Working,
    WaitingForInput,
    Failed,
}

impl SessionLifecycle {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Suspended => "suspended",
            Self::Working => "running",
            Self::WaitingForInput => "waiting",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Attention {
    Bell,
    ApprovalRequired,
    PolicyDeny,
    CredentialIssue,
    StaleData,
}

impl Attention {
    pub const fn marker(self) -> &'static str {
        match self {
            Self::Bell => "bell",
            Self::ApprovalRequired => "approval",
            Self::PolicyDeny => "policy",
            Self::CredentialIssue => "creds",
            Self::StaleData => "stale",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionStats {
    pub duration: Duration,
    pub jobs: u16,
    pub events: u32,
    pub tokens: u64,
    pub cost_micros: u64,
}

/// Whether a running persistent session can be suspended on this platform.
pub(crate) fn warm_suspend_offered() -> bool {
    use capsem_sdk::models::{VmAction, VmLifecycleState};
    VmLifecycleState::Running
        .available_actions(true, false)
        .contains(&VmAction::Pause)
}
