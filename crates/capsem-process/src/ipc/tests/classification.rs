use super::super::*;

/// Maps a service message to the action category it triggers so the dispatcher
/// contract remains exhaustive as the owner protocol grows.
pub(super) fn classify_ipc_message(msg: &ServiceToProcess) -> IpcAction {
    match msg {
        ServiceToProcess::StartTerminalStream | ServiceToProcess::StopTerminalStream => IpcAction::StreamSetup,
        ServiceToProcess::Ping => IpcAction::HealthCheck,
        ServiceToProcess::AcknowledgeBrowserRequest { .. } => IpcAction::BrowserMetadata,
        ServiceToProcess::AwaitCredentialLogin { .. } => IpcAction::CredentialLogin,
        ServiceToProcess::TerminalInput { .. }
        | ServiceToProcess::TerminalResize { .. }
        | ServiceToProcess::TerminalFocus { .. } => IpcAction::Forward,
        ServiceToProcess::Exec { .. }
        | ServiceToProcess::ExecStream { .. }
        | ServiceToProcess::ExecStreamInput { .. }
        | ServiceToProcess::ExecStreamCloseStdin { .. }
        | ServiceToProcess::CancelExec { .. }
        | ServiceToProcess::PublishPort { .. }
        | ServiceToProcess::DeclarePreview { .. }
        | ServiceToProcess::RevokeExposure { .. }
        | ServiceToProcess::ListPublications { .. }
        | ServiceToProcess::CreatePreviewSession { .. }
        | ServiceToProcess::RevokePreviewSessions { .. }
        | ServiceToProcess::ExchangePreviewBootstrap { .. }
        | ServiceToProcess::AdmitPreviewConnection { .. }
        | ServiceToProcess::AdmitContainerPull { .. }
        | ServiceToProcess::LinkAttach { .. }
        | ServiceToProcess::LinkDetach { .. }
        | ServiceToProcess::WriteFile { .. }
        | ServiceToProcess::ReadFile { .. }
        | ServiceToProcess::LogFileBoundary { .. }
        | ServiceToProcess::McpListServers { .. }
        | ServiceToProcess::McpListTools { .. }
        | ServiceToProcess::McpRefreshServer { .. }
        | ServiceToProcess::McpCallTool { .. }
        | ServiceToProcess::CloneState { .. }
        | ServiceToProcess::MeasureUnlinkedFiles { .. }
        | ServiceToProcess::CloneStateComplete { .. } => IpcAction::Job,
        ServiceToProcess::ConnectPort { .. }
        | ServiceToProcess::AbortPorts { .. }
        | ServiceToProcess::PlugCable { .. }
        | ServiceToProcess::UnplugCable { .. } => IpcAction::Unexpected,
        ServiceToProcess::ReloadConfig { .. } => IpcAction::Reload,
        ServiceToProcess::Shutdown { .. } | ServiceToProcess::Suspend => IpcAction::Lifecycle,
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum IpcAction {
    StreamSetup,
    HealthCheck,
    BrowserMetadata,
    CredentialLogin,
    Forward,
    Job,
    Reload,
    Lifecycle,
    Unexpected,
}
