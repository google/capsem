//! Every service route is classified here. A delegate reaches a route only
//! through a row that names the scope it needs; a missing row is a refusal.
use crate::{caller_auth::AuthenticatedActor, ServiceState};
use capsem_api::AgentOperation;
use capsem_core::{agent_access::Grant, managed_sessions::LeaseClock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    /// No delegated scope reaches this route.
    Operator,
    /// Any live grant, limited by the handler to that grant.
    OwnGrant,
    /// Published catalogs, with `discover`.
    Discover,
    /// `inspect`, filtered by the handler to the grant's environments.
    EnvironmentList,
    /// `inspect` on one of the grant's environments.
    Environment,
    /// `propose`; the handler binds the requesting VM before accepting.
    Propose,
    /// `cancel_own`; the handler checks the requester.
    CancelOwn,
    /// `propose`; the handler checks that this grant made the request.
    OwnRequest,
    /// `launch`; the handler checks the environment and every request field.
    Launch,
    /// `inspect` on a bound or launched running VM.
    SessionInspect,
    /// `execute` on a bound or launched running VM.
    SessionExecute,
    /// `manage_owned_sessions`, filtered by the handler to launched VMs.
    ManagedList,
    /// `manage_owned_sessions` on a VM this grant launched, running or not.
    Managed,
}
use Access::*;

pub(crate) struct Route {
    pub(crate) method: &'static str,
    pub(crate) path: &'static str,
    access: Access,
}

const ROUTES: &[(&str, &str, Access)] = &[
    ("POST", "/agent-access", Operator),
    ("GET", "/agent-access/list", OwnGrant),
    ("DELETE", "/agent-access/{id}", Operator),
    ("POST", "/assets/ensure", Operator),
    ("GET", "/assets/status", Operator),
    ("GET", "/connections", Operator),
    ("DELETE", "/connections/authorizations/{transaction_id}", Operator),
    ("GET", "/connections/authorizations/{transaction_id}", Operator),
    ("POST", "/connections/google/authorize", Operator),
    ("DELETE", "/connections/{connection_id}", Operator),
    ("GET", "/connections/{connection_id}", Operator),
    ("PUT", "/corp/edit", Operator),
    ("GET", "/corp/info", Operator),
    ("POST", "/corp/reload", Operator),
    ("POST", "/corp/validate", Operator),
    ("GET", "/credentials", Operator),
    ("POST", "/credentials/inject", Operator),
    ("DELETE", "/credentials/{id}", Operator),
    ("POST", "/credentials/{id}/rotate", Operator),
    ("GET", "/detection/latest", Operator),
    ("GET", "/detection/status", Operator),
    ("GET", "/enforcement/latest", Operator),
    ("GET", "/enforcement/status", Operator),
    ("POST", "/environments/create", Propose),
    ("GET", "/environments/list", EnvironmentList),
    ("GET", "/environments/plugins/list", Operator),
    ("POST", "/environments/{id}/apply", Operator),
    ("POST", "/environments/{id}/changes", Propose),
    ("GET", "/environments/{id}/info", Environment),
    ("GET", "/environments/{id}/plugins/list", Environment),
    ("POST", "/environments/{id}/promote", Operator),
    ("GET", "/environments/{id}/revisions/list", Operator),
    ("GET", "/environments/{id}/revisions/{revision_id}/info", Operator),
    (
        "GET",
        "/environments/{id}/revisions/{revision_id}/readiness",
        Environment,
    ),
    ("POST", "/environments/{id}/revisions/{revision_id}/validate", Operator),
    ("GET", "/environments/{id}/rules/list", Environment),
    ("GET", "/environments/{id}/skills/list", Environment),
    ("GET", "/environments/{id}/skills/{skill_id}/info", Environment),
    ("GET", "/host-logs/{name}", Operator),
    ("GET", "/images", Operator),
    ("POST", "/images/pull", Operator),
    ("GET", "/images/{name}/inventory", Operator),
    ("GET", "/internal/gateway/status", Operator),
    (
        "POST",
        "/internal/vms/{id}/exposures/{exposure_id}/preview-admission",
        Operator,
    ),
    (
        "POST",
        "/internal/vms/{id}/exposures/{exposure_id}/preview-bootstrap",
        Operator,
    ),
    (
        "POST",
        "/internal/vms/{id}/exposures/{exposure_id}/preview-session",
        Operator,
    ),
    ("POST", "/internal/vms/{id}/metrics", Operator),
    ("GET", "/mcps/list", Discover),
    ("GET", "/mcps/{mcp_id}/info", Discover),
    ("GET", "/networks", Operator),
    ("POST", "/networks", Operator),
    ("POST", "/networks/private/resolve", Operator),
    ("DELETE", "/networks/{id}", Operator),
    ("GET", "/networks/{id}", Operator),
    ("GET", "/networks/{id}/logs", Operator),
    ("DELETE", "/networks/{id}/members/{vm_id}", Operator),
    ("PUT", "/networks/{id}/members/{vm_id}", Operator),
    ("GET", "/panics", Operator),
    ("GET", "/plugins/credential_broker/credentials/info", Operator),
    ("POST", "/plugins/credential_broker/credentials/reload", Operator),
    ("GET", "/plugins/list", Operator),
    ("PATCH", "/plugins/{plugin_id}/edit", Operator),
    ("GET", "/plugins/{plugin_id}/info", Operator),
    ("POST", "/proxies", Operator),
    ("POST", "/proxies/{id}/heartbeat", Operator),
    ("POST", "/proxies/{id}/stop", Operator),
    ("POST", "/purge", Operator),
    ("GET", "/requests/list", Operator),
    ("GET", "/requests/{id}/info", Operator),
    ("POST", "/requests/{id}/resolve", CancelOwn),
    ("GET", "/requests/{id}/status", OwnRequest),
    ("POST", "/restart", Operator),
    ("GET", "/rules/list", Discover),
    ("GET", "/rules/{rule_id}/info", Discover),
    ("POST", "/run", Launch),
    ("GET", "/security/latest", Operator),
    ("GET", "/security/status", Operator),
    ("GET", "/service-logs", Operator),
    ("PATCH", "/settings/edit", Operator),
    ("GET", "/settings/info", Operator),
    ("GET", "/skills/list", Discover),
    ("GET", "/skills/{skill_id}/info", Discover),
    ("GET", "/stats", Operator),
    ("GET", "/status", Operator),
    ("GET", "/system/status", Operator),
    ("GET", "/triage", Operator),
    ("POST", "/update/apply", Operator),
    ("POST", "/update/check", Operator),
    ("GET", "/update/status", Operator),
    ("GET", "/version", Operator),
    ("POST", "/vms/create", Launch),
    ("GET", "/vms/list", ManagedList),
    ("POST", "/vms/managed/{request_id}/claim", Operator),
    ("POST", "/vms/managed/{request_id}/close", Operator),
    ("GET", "/vms/{id}/bodies/export.warc.gz", Operator),
    ("GET", "/vms/{id}/bodies/{event_id}", Operator),
    ("POST", "/vms/{id}/browser/acknowledge", Operator),
    ("GET", "/vms/{id}/container", Managed),
    ("GET", "/vms/{id}/credential-grants", Operator),
    ("POST", "/vms/{id}/credential-grants", Operator),
    ("DELETE", "/vms/{id}/credential-grants/{grant_id}", Operator),
    ("GET", "/vms/{id}/credentials", SessionInspect),
    ("GET", "/vms/{id}/credentials/login", Operator),
    ("POST", "/vms/{id}/credentials/login", Operator),
    ("POST", "/vms/{id}/credentials/request", Propose),
    ("DELETE", "/vms/{id}/delete", Managed),
    ("GET", "/vms/{id}/detection/latest", Operator),
    ("GET", "/vms/{id}/detection/status", Operator),
    ("GET", "/vms/{id}/enforcement/latest", Operator),
    ("GET", "/vms/{id}/enforcement/status", Operator),
    ("POST", "/vms/{id}/exec", SessionExecute),
    ("GET", "/vms/{id}/exposures", Operator),
    ("POST", "/vms/{id}/exposures", Operator),
    ("DELETE", "/vms/{id}/exposures/{exposure_id}", Operator),
    ("DELETE", "/vms/{id}/exposures/{exposure_id}/preview-session", Operator),
    ("GET", "/vms/{id}/files/content", Managed),
    ("POST", "/vms/{id}/files/content", Managed),
    ("GET", "/vms/{id}/files/list", Managed),
    ("POST", "/vms/{id}/fork", Operator),
    ("GET", "/vms/{id}/fork/status", Operator),
    ("GET", "/vms/{id}/history", Managed),
    ("GET", "/vms/{id}/history/counts", Operator),
    ("GET", "/vms/{id}/history/processes", Operator),
    ("GET", "/vms/{id}/history/transcript", Operator),
    ("GET", "/vms/{id}/info", Managed),
    ("GET", "/vms/{id}/logs", Managed),
    ("GET", "/vms/{id}/mcps", SessionInspect),
    ("POST", "/vms/{id}/mcps/{server_id}/refresh", SessionExecute),
    ("GET", "/vms/{id}/mcps/{server_id}/tools", SessionInspect),
    (
        "POST",
        "/vms/{id}/mcps/{server_id}/tools/{tool_id}/call",
        SessionExecute,
    ),
    ("POST", "/vms/{id}/pause", Managed),
    ("POST", "/vms/{id}/preserve-failure", Operator),
    ("GET", "/vms/{id}/readiness", Managed),
    ("POST", "/vms/{id}/resume", Managed),
    ("POST", "/vms/{id}/save", Managed),
    ("GET", "/vms/{id}/save/status", Operator),
    ("GET", "/vms/{id}/security/asks", Operator),
    ("POST", "/vms/{id}/security/asks/{ask_id}/resolve", Operator),
    ("GET", "/vms/{id}/security/latest", Operator),
    ("GET", "/vms/{id}/security/status", Operator),
    ("GET", "/vms/{id}/skills/list", SessionInspect),
    ("GET", "/vms/{id}/skills/{skill_id}/info", SessionInspect),
    ("POST", "/vms/{id}/start", Managed),
    ("GET", "/vms/{id}/stats/detail", Managed),
    ("GET", "/vms/{id}/stats/summary", Managed),
    ("GET", "/vms/{id}/status", Operator),
    ("POST", "/vms/{id}/stop", Managed),
    ("GET", "/vms/{id}/stream", Operator),
    ("GET", "/vms/{id}/timeline", Managed),
];

pub(crate) fn classify(method: &axum::http::Method, path: Option<&str>) -> Option<Route> {
    let path = path?;
    ROUTES
        .iter()
        .find(|(row_method, row_path, _)| *row_method == method.as_str() && *row_path == path)
        .map(|&(method, path, access)| Route { method, path, access })
}

impl Route {
    /// `path` is the raw request path. IDs are canonical UUIDs, so an encoded
    /// or aliased spelling never equals a granted one.
    pub(crate) fn admits(
        &self,
        state: &ServiceState,
        actor: &mut AuthenticatedActor,
        grant: &Grant,
        path: &str,
    ) -> bool {
        let clock = || LeaseClock::now().ok();
        let target = path.split('/').nth(2);
        match self.access {
            Operator => false,
            OwnGrant => grant.is_live(clock),
            Discover => crate::environment_routes::catalog_discovery::permits_discover(actor),
            EnvironmentList => crate::environment_routes::library::permits_list(actor),
            Environment => target.is_some_and(|id| crate::environment_routes::permits_inspect(actor, id)),
            Propose => crate::environment_routes::proposals::permits_submit(actor),
            OwnRequest => crate::environment_routes::request_status::permits_read(actor),
            CancelOwn => crate::environment_routes::decisions::permits_cancel(actor),
            Launch => grant.authorizes_operation(AgentOperation::Launch, clock),
            SessionInspect => target.is_some_and(|id| actor.bind_session(state, id, AgentOperation::Inspect)),
            SessionExecute => target.is_some_and(|id| actor.bind_session(state, id, AgentOperation::Execute)),
            ManagedList => grant.authorizes_operation(AgentOperation::ManageOwnedSessions, clock),
            Managed => target.is_some_and(|id| grant.manages(id, clock)),
        }
    }

    /// These handlers do not check the grant again after their own waits, so
    /// the middleware withholds a result that outlived its authority.
    pub(crate) fn withholds_late_result(&self) -> bool {
        matches!(self.access, OwnGrant | ManagedList | Managed)
    }
}

#[cfg(test)]
mod tests;
