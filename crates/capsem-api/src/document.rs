//! The selected public HTTP contract. Every schema comes from a Rust wire type.

use crate::*;
use utoipa::openapi::path::{HttpMethod, OperationBuilder, ParameterBuilder, ParameterIn, PathItem, PathsBuilder};
use utoipa::openapi::request_body::RequestBodyBuilder;
use utoipa::openapi::schema::{ComponentsBuilder, KnownFormat, ObjectBuilder, SchemaFormat, Type};
use utoipa::openapi::security::{Http, HttpAuthScheme, SecurityRequirement, SecurityScheme};
use utoipa::openapi::{Content, ContentBuilder, Info, OpenApi, Ref, Required, ResponseBuilder};
use utoipa::{IntoParams, ToSchema};

/// Build the same contract served by the gateway and exported for SDK generation.
pub fn openapi() -> OpenApi {
    let mut doc = Document::default();
    doc.schema::<crate::stream::TerminalState>();
    doc.schema::<capsem_proto::terminal::TerminalEvent>();
    doc.schema::<crate::stream::StreamControl>();
    doc.schema::<crate::stream::StreamStatus>();
    doc.get::<HypervisorInfo>("/status", "getHypervisorInfo");
    let restart = doc.operation_status::<RestartResponse>("/restart", "restartHypervisor", "202")
        .description(Some("Restart a managed hypervisor with no active or starting VMs. The gateway rotates its bearer token; obtain fresh credentials and reconnect explicitly. Never replay this mutation."));
    doc.add("/restart", HttpMethod::Post, restart);
    doc.post::<CreateAgentAccessRequest, CreateAgentAccessResponse>("/agent-access", "createAgentAccess");
    let access = doc
        .operation::<AgentAccessListResponse>("/agent-access/list", "listAgentAccess")
        .description(Some("List live delegated access. A delegated caller sees only its own operations, environments and expiry. Capabilities are never returned."));
    doc.add("/agent-access/list", HttpMethod::Get, access);
    let revoke = doc.operation::<VmActionResponse>("/agent-access/{id}", "revokeAgentAccess");
    doc.add("/agent-access/{id}", HttpMethod::Delete, revoke);
    let environments = doc
        .operation::<environments::EnvironmentListResponse>("/environments/list", "listEnvironments")
        .description(Some("Discover committed saved environments within the caller's scope. Continue search while next_cursor is present, including after an empty page."))
        .parameters(Some(environments::EnvironmentListQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/environments/list", HttpMethod::Get, environments);
    doc.get::<environments::EnvironmentCurrentResponse>("/environments/{id}/info", "getEnvironmentInfo");
    doc.get::<environments::EnvironmentPluginListResponse>("/environments/plugins/list", "listNewEnvironmentPlugins");
    let plugins = doc
        .operation::<environments::EnvironmentPluginListResponse>("/environments/{id}/plugins/list", "listEnvironmentPlugins")
        .description(Some("Inspect configured and effective plugins for a saved environment under current corporate policy. Supply revision_id to require the exact current revision."))
        .parameters(Some(environments::EnvironmentPolicyListQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/environments/{id}/plugins/list", HttpMethod::Get, plugins);
    let rules = doc
        .operation::<EnvironmentRuleListResponse>("/environments/{id}/rules/list", "listEnvironmentRules")
        .description(Some("Compile the saved environment's rules using current corporate policy and admitted catalog definitions. Supply revision_id to require the exact current revision."))
        .parameters(Some(environments::EnvironmentPolicyListQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/environments/{id}/rules/list", HttpMethod::Get, rules);
    let skills = doc
        .operation::<EnvironmentSkillListResponse>("/environments/{id}/skills/list", "listEnvironmentSkills")
        .description(Some(
            "List selected pins and their availability. Continue with next_cursor against the same saved revision.",
        ))
        .parameters(Some(environments::EnvironmentSkillListQuery::into_params(|| {
            Some(ParameterIn::Query)
        })));
    doc.add("/environments/{id}/skills/list", HttpMethod::Get, skills);
    let skill = doc
        .operation::<EnvironmentSkillDetailResponse>("/environments/{id}/skills/{skill_id}/info", "getEnvironmentSkill")
        .description(Some(
            "Read the complete UTF-8 file dictionary for an admitted skill from the selected revision.",
        ))
        .parameters(Some(environments::EnvironmentPolicyListQuery::into_params(|| {
            Some(ParameterIn::Query)
        })));
    doc.add("/environments/{id}/skills/{skill_id}/info", HttpMethod::Get, skill);
    let catalog_skills = doc
        .operation::<environments::SkillCatalogListResponse>("/skills/list", "listCatalogSkills")
        .description(Some("Discover available skill versions in the currently configured OCI catalog. Continue with next_cursor against the same source and digest."))
        .parameters(Some(environments::CatalogListQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/skills/list", HttpMethod::Get, catalog_skills);
    let catalog_skill = doc
        .operation::<environments::SkillCatalogDetailResponse>("/skills/{skill_id}/info", "getCatalogSkill")
        .description(Some("Read every UTF-8 file for an exact skill version from the listed OCI catalog snapshot. A moved snapshot returns a conflict."))
        .parameters(Some(environments::CatalogEntryQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/skills/{skill_id}/info", HttpMethod::Get, catalog_skill);
    let catalog_rules = doc
        .operation::<RuleCatalogListResponse>("/rules/list", "listCatalogRules")
        .description(Some("Discover available access and detection rules in the configured OCI catalog. Continue with next_cursor against the same source and digest."))
        .parameters(Some(environments::CatalogListQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/rules/list", HttpMethod::Get, catalog_rules);
    let catalog_rule = doc
        .operation::<RuleCatalogDetailResponse>("/rules/{rule_id}/info", "getCatalogRule")
        .description(Some("Read the typed template and parameter definitions for an exact rule version. A moved catalog snapshot returns a conflict."))
        .parameters(Some(environments::CatalogEntryQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/rules/{rule_id}/info", HttpMethod::Get, catalog_rule);
    let catalog_mcps = doc
        .operation::<environments::McpCatalogListResponse>("/mcps/list", "listCatalogMcps")
        .description(Some("Discover published MCP server versions in the configured, digest-pinned OCI catalog. Continue with next_cursor against the same source and digest."))
        .parameters(Some(environments::CatalogListQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/mcps/list", HttpMethod::Get, catalog_mcps);
    let catalog_mcp = doc
        .operation::<environments::McpCatalogDetailResponse>("/mcps/{mcp_id}/info", "getCatalogMcp")
        .description(Some("Read the published server template, configuration requirements and optional tool index for an exact version. A moved catalog snapshot returns a conflict. This route only contacts the OCI registry."))
        .parameters(Some(environments::CatalogEntryQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/mcps/{mcp_id}/info", HttpMethod::Get, catalog_mcp);
    let revisions = doc
        .operation::<EnvironmentRevisionListResponse>("/environments/{id}/revisions/list", "listEnvironmentRevisions")
        .description(Some("List committed revisions newest first for the operator."))
        .parameters(Some(environments::EnvironmentRevisionListQuery::into_params(|| {
            Some(ParameterIn::Query)
        })));
    doc.add("/environments/{id}/revisions/list", HttpMethod::Get, revisions);
    doc.get::<EnvironmentRevisionDetailResponse>(
        "/environments/{id}/revisions/{revision_id}/info",
        "getEnvironmentRevision",
    );
    doc.post::<environments::EnvironmentTomlValidationRequest, EnvironmentTomlValidationResponse>(
        "/environments/{id}/revisions/{revision_id}/validate",
        "validateEnvironmentToml",
    );
    doc.get::<environments::EnvironmentReadinessResponse>(
        "/environments/{id}/revisions/{revision_id}/readiness",
        "getEnvironmentReadiness",
    );
    let request = doc.schema::<EnvironmentCreateRequest>();
    let create = doc.operation::<EnvironmentMutationResponse>("/environments/create", "createEnvironment")
        .description(Some("An operator creates a blueprint directly. A delegated caller proposes a reviewed fork for the running sandbox named by requesting_sandbox. The service verifies the caller's scope and generation and selects the acknowledged base revision. Reconcile with the same request ID after interruption. Skills and rules resolve from configured catalogs. MCP catalog selections record exact verified definitions and configured inputs, and their launch requires scoped runtime preparation. Anonymous public HTTPS Git references resolve under current corporate policy. The launch path prepares the sandbox checkout."))
        .request_body(Some(RequestBodyBuilder::new().required(Some(Required::True))
            .content("application/json", Content::new(Some(request))).build()))
        .extensions(Some([("x-capsem-request-timeout-ms", IMAGE_PULL_REQUEST_TIMEOUT_MS)].into_iter().collect()));
    doc.add("/environments/create", HttpMethod::Post, create);
    let request = doc.schema::<environments::EnvironmentChangeIntent>();
    let change = doc.operation::<EnvironmentMutationResponse>("/environments/{id}/changes", "changeEnvironment")
        .description(Some("An operator publishes a blueprint revision, approves an exact verified image update, or archives the exact current revision. A published edit or image update returns its changed settings and timing alongside the receipt when both committed revisions are available. Archival prevents new sandbox creation while preserving pinned work. A scoped agent queues an edit proposal at the exact base revision of its running sandbox. Reconcile the same request ID after interruption."))
        .request_body(Some(RequestBodyBuilder::new().required(Some(Required::True))
            .content("application/json", Content::new(Some(request))).build()))
        .extensions(Some([("x-capsem-request-timeout-ms", IMAGE_PULL_REQUEST_TIMEOUT_MS)].into_iter().collect()));
    doc.add("/environments/{id}/changes", HttpMethod::Post, change);
    let request = doc.schema::<environments::EnvironmentPromotionRequest>();
    let promote = doc.operation::<EnvironmentMutationResponse>("/environments/{id}/promote", "promoteEnvironment")
        .description(Some("An operator promotes the exact reviewed fork revision into its parent for future sandboxes. A changed parent requires a new review. Existing sandboxes keep their pinned revisions. Reconcile the same request ID after interruption."))
        .request_body(Some(RequestBodyBuilder::new().required(Some(Required::True))
            .content("application/json", Content::new(Some(request))).build()))
        .extensions(Some([("x-capsem-request-timeout-ms", IMAGE_PULL_REQUEST_TIMEOUT_MS)].into_iter().collect()));
    doc.add("/environments/{id}/promote", HttpMethod::Post, promote);
    let request = doc.schema::<EnvironmentApplyIntent>();
    let apply = doc.operation::<EnvironmentApplyResponse>("/environments/{id}/apply", "applyEnvironment")
        .description(Some("An operator applies an exact saved revision to selected sandbox generations and their reviewed bases. An unchanged request ID retrieves its receipt. With preview=true, send the selection without a request ID or reason to review live and next-start changes without recording an application. Live changes compare with the acknowledged policy; next-start changes compare with the booted workload."))
        .parameters(Some(environments::EnvironmentApplyQuery::into_params(|| Some(ParameterIn::Query))))
        .request_body(Some(RequestBodyBuilder::new().required(Some(Required::True))
            .content("application/json", Content::new(Some(request))).build()))
        .extensions(Some([("x-capsem-request-timeout-ms", IMAGE_PULL_REQUEST_TIMEOUT_MS)].into_iter().collect()));
    doc.add("/environments/{id}/apply", HttpMethod::Post, apply);
    let requests = doc
        .operation::<requests::RequestListResponse>("/requests/list", "listRequests")
        .description(Some("List durable environment requests visible to the operator."))
        .parameters(Some(requests::RequestListQuery::into_params(|| {
            Some(ParameterIn::Query)
        })));
    doc.add("/requests/list", HttpMethod::Get, requests);
    doc.get::<requests::RequestDetailResponse>("/requests/{id}/info", "getRequestInfo");
    let status = doc
        .operation::<EnvironmentMutationResponse>("/requests/{id}/status", "getRequestStatus")
        .description(Some("Read the outcome of one environment request without its review content. A delegated caller can read only requests it made."));
    doc.add("/requests/{id}/status", HttpMethod::Get, status);
    doc.post::<RequestResolveRequest, EnvironmentMutationResponse>("/requests/{id}/resolve", "resolveRequest");
    doc.get::<ListResponse>("/vms/list", "listVms");
    doc.post::<ProvisionRequest, ProvisionResponse>("/vms/create", "createVm");
    doc.post::<ManagedSessionClaimRequest, ManagedSessionClaimResponse>(
        "/vms/managed/{request_id}/claim",
        "claimManagedSession",
    );
    doc.post::<ManagedSessionCloseRequest, ManagedSessionCloseResponse>(
        "/vms/managed/{request_id}/close",
        "closeManagedSession",
    );
    doc.post::<RunRequest, ExecResponse>("/run", "runVm");
    doc.post::<PurgeRequest, PurgeResponse>("/purge", "purgeVms");
    doc.post::<CreateProxyRequest, CreateProxyResponse>("/proxies", "createProxy");
    doc.post::<ProxyLeaseRequest, ProxyHeartbeatResponse>("/proxies/{id}/heartbeat", "heartbeatProxy");
    doc.post::<ProxyLeaseRequest, StopProxyResponse>("/proxies/{id}/stop", "stopProxy");
    doc.post::<PersistRequest, PersistResponse>("/vms/{id}/save", "persistVm");
    doc.get::<SandboxInfo>("/vms/{id}/info", "getVmInfo");
    doc.get::<VmMcpServersResponse>("/vms/{id}/mcps", "listVmMcps");
    let mcp_tools_path = "/vms/{id}/mcps/{server_id}/tools";
    let mcp_tools = doc
        .operation::<VmMcpToolsResponse>(mcp_tools_path, "listVmMcpTools")
        .parameters(Some(VmMcpToolsQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add(mcp_tools_path, HttpMethod::Get, mcp_tools);
    doc.empty_post::<VmMcpRefreshResponse>("/vms/{id}/mcps/{server_id}/refresh", "refreshVmMcpServer");
    doc.post::<serde_json::Value, serde_json::Value>(
        "/vms/{id}/mcps/{server_id}/tools/{tool_id}/call",
        "callVmMcpTool",
    );
    let vm_skills = doc
        .operation::<VmSkillListResponse>("/vms/{id}/skills/list", "listVmSkills")
        .description(Some(
            "List selected skills from the acknowledged boot revision of a live sandbox.",
        ))
        .parameters(Some(environments::EnvironmentSkillListQuery::into_params(|| {
            Some(ParameterIn::Query)
        })));
    doc.add("/vms/{id}/skills/list", HttpMethod::Get, vm_skills);
    let vm_skill = doc
        .operation::<VmSkillDetailResponse>("/vms/{id}/skills/{skill_id}/info", "getVmSkill")
        .description(Some(
            "Read the complete pinned skill files allowed for the acknowledged sandbox generation.",
        ))
        .parameters(Some(environments::EnvironmentPolicyListQuery::into_params(|| {
            Some(ParameterIn::Query)
        })));
    doc.add("/vms/{id}/skills/{skill_id}/info", HttpMethod::Get, vm_skill);
    let intent = doc.schema::<VmLifecycleIntent>();
    let readiness = doc
        .operation::<VmReadinessResponse>("/vms/{id}/readiness", "getVmReadiness")
        .parameter(
            ParameterBuilder::new()
                .name("intent")
                .parameter_in(ParameterIn::Query)
                .required(Required::True)
                .schema(Some(intent)),
        );
    doc.add("/vms/{id}/readiness", HttpMethod::Get, readiness);
    doc.get::<VmStatusResponse>("/vms/{id}/status", "getVmStatus");
    doc.post::<BrowserAcknowledgeRequest, BrowserAcknowledgeResponse>(
        "/vms/{id}/browser/acknowledge",
        "acknowledgeBrowserRequest",
    );
    let asks = doc
        .operation::<SecurityAskListResponse>("/vms/{id}/security/asks", "listSecurityAsks")
        .parameters(Some(SecurityAskListQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/vms/{id}/security/asks", HttpMethod::Get, asks);
    doc.post::<SecurityAskResolveRequest, SecurityAskRequest>(
        "/vms/{id}/security/asks/{ask_id}/resolve",
        "resolveSecurityAsk",
    );
    doc.get::<ContainerStatusResponse>("/vms/{id}/container", "getVmContainer");
    doc.images();
    doc.get::<CredentialInventoryResponse>("/credentials", "listCredentials");
    doc.get::<CredentialInventoryResponse>("/vms/{id}/credentials", "listVmCredentials");
    doc.post::<CredentialInjectRequest, CredentialInjectResponse>("/credentials/inject", "injectCredential");
    doc.post::<CredentialRotateRequest, CredentialBindingResponse>("/credentials/{id}/rotate", "rotateCredential");
    let revoke = doc.operation::<CredentialBindingResponse>("/credentials/{id}", "revokeCredential");
    doc.add("/credentials/{id}", HttpMethod::Delete, revoke);
    doc.post::<CredentialAccessRequest, CredentialAccessResponse>(
        "/vms/{id}/credentials/request",
        "requestCredentialAccess",
    );
    doc.post::<CredentialLoginRequest, CredentialLoginStarted>("/vms/{id}/credentials/login", "beginCredentialLogin");
    doc.get::<CredentialLoginStatus>("/vms/{id}/credentials/login", "getCredentialLoginStatus");
    doc.connections();
    doc.exposures();
    doc.post::<ExecRequest, ExecResponse>("/vms/{id}/exec", "execVm");
    doc.post::<ForkRequest, ForkResponse>("/vms/{id}/fork", "forkVm");
    doc.optional_post::<VmStartRequest, ProvisionResponse>("/vms/{id}/start", "startVm");
    doc.optional_post::<VmStartRequest, ProvisionResponse>("/vms/{id}/resume", "resumeVm");
    doc.empty_post::<StopResponse>("/vms/{id}/stop", "stopVm");
    doc.empty_post::<VmActionResponse>("/vms/{id}/pause", "pauseVm");
    let delete = doc.operation::<VmActionResponse>("/vms/{id}/delete", "deleteVm");
    doc.add("/vms/{id}/delete", HttpMethod::Delete, delete);
    doc.logs();
    doc.get::<VmStatsSummaryResponse>("/vms/{id}/stats/summary", "getVmStatsSummary");
    doc.get::<VmStatsDetailResponse>("/vms/{id}/stats/detail", "getVmStatsDetail");
    let bodies = doc
        .operation::<bodies::EventBodiesResponse>("/vms/{id}/bodies/{event_id}", "getVmEventBodies")
        .parameters(Some(EventBodiesQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/vms/{id}/bodies/{event_id}", HttpMethod::Get, bodies);
    let archive = doc
        .operation::<ErrorResponse>("/vms/{id}/bodies/export.warc.gz", "exportVmBodies")
        .response(
            "200",
            ResponseBuilder::new().description("WARC 1.1 gzip stream").content(
                "application/gzip",
                ContentBuilder::new()
                    .schema(Some(
                        ObjectBuilder::new()
                            .schema_type(Type::String)
                            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary))),
                    ))
                    .build(),
            ),
        );
    doc.add("/vms/{id}/bodies/export.warc.gz", HttpMethod::Get, archive);
    let timeline = doc
        .operation::<TimelineResponse>("/vms/{id}/timeline", "getVmTimeline")
        .parameters(Some(TimelineQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/vms/{id}/timeline", HttpMethod::Get, timeline);
    doc.schema::<HistoryLayerFilter>();
    let history = doc
        .operation::<HistoryResponse>("/vms/{id}/history", "getVmHistory")
        .parameters(Some(HistoryQuery::into_params(|| Some(ParameterIn::Query))));
    doc.add("/vms/{id}/history", HttpMethod::Get, history);
    doc.diagnostics();
    doc.get::<AssetStatus>("/assets/status", "getAssetStatus");
    doc.get::<UpdateStatusResponse>("/update/status", "getUpdateStatus");
    doc.post::<UpdateCheckRequest, UpdateActionResponse>("/update/check", "checkHypervisorUpdate");
    doc.post::<UpdateApplyRequest, UpdateActionResponse>("/update/apply", "updateHypervisor");
    doc.networks();
    doc.files();
    doc.finish()
}

#[derive(Default)]
struct Document {
    paths: PathsBuilder,
    components: ComponentsBuilder,
}

/// The gateway HTTP contract's own version. It does not track the binary
/// version: a patch release must not invalidate a checked-in specification or
/// force every generated SDK to be regenerated, and an SDK built against the
/// contract keeps working across binary releases. Raise it when the contract
/// changes in a way clients must notice.
pub const CONTRACT_VERSION: &str = "3.6.0";

impl Document {
    fn connections(&mut self) {
        let catalog = self
            .operation::<ConnectionListResponse>("/connections", "listConnections")
            .parameters(Some(ConnectionListQuery::into_params(|| Some(ParameterIn::Query))));
        self.add("/connections", HttpMethod::Get, catalog);
        self.post_status::<AuthorizeGoogleRequest, AuthorizeGoogleResponse>(
            "/connections/google/authorize",
            "authorizeGoogleConnection",
            "202",
        );
        self.get::<AuthorizationTransaction>(
            "/connections/authorizations/{transaction_id}",
            "getConnectionAuthorization",
        );
        let cancel = self.operation::<AuthorizationTransaction>(
            "/connections/authorizations/{transaction_id}",
            "cancelConnectionAuthorization",
        );
        self.add(
            "/connections/authorizations/{transaction_id}",
            HttpMethod::Delete,
            cancel,
        );
        self.get::<ConnectionSummary>("/connections/{connection_id}", "getConnection");
        let disconnect =
            self.operation_status::<DisconnectResponse>("/connections/{connection_id}", "disconnectConnection", "202");
        self.add("/connections/{connection_id}", HttpMethod::Delete, disconnect);
        self.get::<SessionGrantListResponse>("/vms/{id}/credential-grants", "listSessionCredentialGrants");
        self.post_status::<CreateSessionGrantRequest, SessionGrantSummary>(
            "/vms/{id}/credential-grants",
            "createSessionCredentialGrant",
            "201",
        );
        let revoke = self.operation::<RevokeSessionGrantResponse>(
            "/vms/{id}/credential-grants/{grant_id}",
            "revokeSessionCredentialGrant",
        );
        self.add("/vms/{id}/credential-grants/{grant_id}", HttpMethod::Delete, revoke);
    }

    fn schema<T: ToSchema>(&mut self) -> Ref {
        let mut nested = Vec::new();
        T::schemas(&mut nested);
        self.components = std::mem::take(&mut self.components)
            .schema_from::<T>()
            .schemas_from_iter(nested);
        Ref::from_schema_name(T::name())
    }

    fn operation<T: ToSchema>(&mut self, path: &str, id: &str) -> OperationBuilder {
        self.operation_status::<T>(path, id, "200")
    }

    fn operation_status<T: ToSchema>(&mut self, path: &str, id: &str, status: &str) -> OperationBuilder {
        let result = self.schema::<T>();
        let error = self.schema::<ErrorResponse>();
        let mut operation = OperationBuilder::new()
            .operation_id(Some(id))
            .response(
                status,
                ResponseBuilder::new()
                    .description("Success")
                    .content("application/json", Content::new(Some(result))),
            )
            .response(
                "default",
                ResponseBuilder::new()
                    .description("HTTP error; inspect status and error body")
                    .content("application/json", Content::new(Some(error)))
                    .content(
                        "text/plain",
                        Content::new(Some(ObjectBuilder::new().schema_type(Type::String))),
                    ),
            );
        for name in path
            .split('/')
            .filter_map(|segment| segment.strip_prefix('{').and_then(|value| value.strip_suffix('}')))
        {
            if path == "/host-logs/{name}" && name == "name" {
                continue;
            }
            operation = operation.parameter(
                ParameterBuilder::new()
                    .name(name)
                    .parameter_in(ParameterIn::Path)
                    .required(Required::True)
                    .schema(Some(ObjectBuilder::new().schema_type(Type::String))),
            );
        }
        operation
    }

    fn add(&mut self, path: &str, method: HttpMethod, operation: OperationBuilder) {
        self.paths = std::mem::take(&mut self.paths).path(path, PathItem::new(method, operation.build()));
    }

    fn get<T: ToSchema>(&mut self, path: &str, id: &str) {
        let operation = self.operation::<T>(path, id);
        self.add(path, HttpMethod::Get, operation);
    }

    fn optional_post<Q: ToSchema, T: ToSchema>(&mut self, path: &str, id: &str) {
        let request = self.schema::<Q>();
        let operation = self.operation::<T>(path, id).request_body(Some(
            RequestBodyBuilder::new()
                .required(Some(Required::False))
                .content("application/json", Content::new(Some(request)))
                .build(),
        ));
        self.add(path, HttpMethod::Post, operation);
    }

    fn post<Q: ToSchema, T: ToSchema>(&mut self, path: &str, id: &str) {
        self.post_status::<Q, T>(path, id, "200");
    }

    fn post_status<Q: ToSchema, T: ToSchema>(&mut self, path: &str, id: &str, status: &str) {
        let request = self.schema::<Q>();
        let operation = self.operation_status::<T>(path, id, status).request_body(Some(
            RequestBodyBuilder::new()
                .required(Some(Required::True))
                .content("application/json", Content::new(Some(request)))
                .build(),
        ));
        self.add(path, HttpMethod::Post, operation);
    }

    fn empty_post<T: ToSchema>(&mut self, path: &str, id: &str) {
        let operation = self.operation::<T>(path, id);
        self.add(path, HttpMethod::Post, operation);
    }

    fn exposures(&mut self) {
        self.get::<ExposureListResponse>("/vms/{id}/exposures", "listVmExposures");
        self.post::<ExposureRequest, ExposureInfo>("/vms/{id}/exposures", "createVmExposure");
        let path = "/vms/{id}/exposures/{exposure_id}";
        let revoke = self.operation::<VmActionResponse>(path, "deleteVmExposure");
        self.add(path, HttpMethod::Delete, revoke);
        self.empty_post::<PreviewSessionResponse>(
            "/vms/{id}/exposures/{exposure_id}/preview-session",
            "createVmPreviewSession",
        );
        let sessions = "/vms/{id}/exposures/{exposure_id}/preview-session";
        let revoke_sessions = self.operation::<PreviewSessionsRevokedResponse>(sessions, "revokeVmPreviewSessions");
        self.add(sessions, HttpMethod::Delete, revoke_sessions);
    }

    fn images(&mut self) {
        let path = "/images/{name}/inventory";
        let inventory = self
            .operation::<ImageInventoryResponse>(path, "getImageInventory")
            .parameters(Some(ImageInventoryQuery::into_params(|| Some(ParameterIn::Query))));
        self.add(path, HttpMethod::Get, inventory);
        let list = self
            .operation::<ImageListResponse>("/images", "listImages")
            .parameters(Some(ImageListQuery::into_params(|| Some(ParameterIn::Query))));
        self.add("/images", HttpMethod::Get, list);
        let request = self.schema::<ImagePullRequest>();
        let pull = self
            .operation::<ImagePullResponse>("/images/pull", "pullImage")
            .parameters(Some(ImagePullQuery::into_params(|| Some(ParameterIn::Query))))
            .request_body(Some(
                RequestBodyBuilder::new()
                    .required(Some(Required::True))
                    .content("application/json", Content::new(Some(request)))
                    .build(),
            ))
            .extensions(Some(
                [("x-capsem-request-timeout-ms", IMAGE_PULL_REQUEST_TIMEOUT_MS)]
                    .into_iter()
                    .collect(),
            ));
        self.add("/images/pull", HttpMethod::Post, pull);
    }

    fn networks(&mut self) {
        self.get::<NetworkListResponse>("/networks", "listNetworks");
        self.post_status::<CreateNetworkRequest, NetworkInfo>("/networks", "createNetwork", "201");
        self.get::<NetworkInfo>("/networks/{id}", "getNetwork");

        let delete = self.operation::<VmActionResponse>("/networks/{id}", "deleteNetwork");
        self.add("/networks/{id}", HttpMethod::Delete, delete);

        let member_path = "/networks/{id}/members/{vm_id}";
        let attach = self.operation::<NetworkInfo>(member_path, "attachNetworkMember");
        self.add(member_path, HttpMethod::Put, attach);
        let detach = self.operation::<NetworkInfo>(member_path, "detachNetworkMember");
        self.add(member_path, HttpMethod::Delete, detach);

        let logs_path = "/networks/{id}/logs";
        let logs = self
            .operation::<NetworkLogsResponse>(logs_path, "getNetworkLogs")
            .parameters(Some(NetworkLogsQuery::into_params(|| Some(ParameterIn::Query))));
        self.add(logs_path, HttpMethod::Get, logs);
    }

    fn diagnostics(&mut self) {
        let panics = self
            .operation::<PanicsResponse>("/panics", "getPanics")
            .parameters(Some(TriageQuery::into_params(|| Some(ParameterIn::Query))));
        self.add("/panics", HttpMethod::Get, panics);
        let triage = self
            .operation::<TriageResponse>("/triage", "getTriage")
            .parameters(Some(TriageQuery::into_params(|| Some(ParameterIn::Query))));
        self.add("/triage", HttpMethod::Get, triage);
    }

    fn logs(&mut self) {
        let path = "/vms/{id}/logs";
        let operation = self
            .operation::<LogsResponse>(path, "getVmLogs")
            .parameters(Some(LogQuery::into_params(|| Some(ParameterIn::Query))));
        self.add(path, HttpMethod::Get, operation);

        let path = "/host-logs/{name}";
        let source = self.schema::<HostLogSource>();
        let result = self.schema::<HostLogsResponse>();
        let operation = self
            .operation::<HostLogsResponse>(path, "getHypervisorLogs")
            .description(Some(
                "Send Accept: application/json for the typed response. Without it the route returns plain text.",
            ))
            .parameter(
                ParameterBuilder::new()
                    .name("name")
                    .parameter_in(ParameterIn::Path)
                    .required(Required::True)
                    .schema(Some(source)),
            )
            .parameters(Some(LogQuery::into_params(|| Some(ParameterIn::Query))))
            .response(
                "200",
                ResponseBuilder::new()
                    .description("Bounded, filtered log tail")
                    .content("application/json", Content::new(Some(result)))
                    .content(
                        "text/plain",
                        Content::new(Some(ObjectBuilder::new().schema_type(Type::String))),
                    ),
            );
        self.add(path, HttpMethod::Get, operation);
    }

    fn files(&mut self) {
        // Absolute paths resolve against what the VM (or its container) sees;
        // `exact` keeps `path` literal, relative to the workspace root.
        let exact = ParameterBuilder::new()
            .name("exact")
            .parameter_in(ParameterIn::Query)
            .schema(Some(ObjectBuilder::new().schema_type(Type::Boolean)))
            .build();
        let path = "/vms/{id}/files/list";
        let operation = self
            .operation::<FileListResponse>(path, "listVmFiles")
            .parameter(
                ParameterBuilder::new()
                    .name("path")
                    .parameter_in(ParameterIn::Query)
                    .schema(Some(ObjectBuilder::new().schema_type(Type::String))),
            )
            .parameter(
                ParameterBuilder::new()
                    .name("depth")
                    .parameter_in(ParameterIn::Query)
                    .schema(Some(ObjectBuilder::new().schema_type(Type::Integer))),
            )
            .parameter(exact.clone());
        self.add(path, HttpMethod::Get, operation);

        let path = "/vms/{id}/files/content";
        let query = ParameterBuilder::new()
            .name("path")
            .parameter_in(ParameterIn::Query)
            .required(Required::True)
            .schema(Some(ObjectBuilder::new().schema_type(Type::String)))
            .build();
        let binary = ContentBuilder::new()
            .schema(Some(
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary))),
            ))
            .build();
        let download = self
            .operation::<UploadResponse>(path, "downloadVmFile")
            .parameter(query.clone())
            .parameter(exact.clone())
            .response(
                "200",
                ResponseBuilder::new()
                    .description("File bytes")
                    .content("application/octet-stream", binary.clone()),
            );
        self.add(path, HttpMethod::Get, download);
        let upload = self
            .operation::<UploadResponse>(path, "uploadVmFile")
            .parameter(query)
            .parameter(exact)
            .request_body(Some(
                RequestBodyBuilder::new()
                    .required(Some(Required::True))
                    .content("application/octet-stream", binary)
                    .build(),
            ));
        self.add(path, HttpMethod::Post, upload);
    }

    fn finish(self) -> OpenApi {
        let mut api = OpenApi::new(Info::new("Capsem Gateway", CONTRACT_VERSION), self.paths.build());
        api.components = Some(
            self.components
                .security_scheme("bearerAuth", SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)))
                .build(),
        );
        api.security = Some(vec![SecurityRequirement::new("bearerAuth", Vec::<String>::new())]);
        api
    }
}
