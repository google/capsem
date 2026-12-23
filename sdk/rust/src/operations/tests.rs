use super::*;
use crate::transport::CallOptions;

use crate::test_contract::Case;

// Serde may populate omitted optional fields at any object depth. Verify every
// supplied wire value, including complete arrays, without rejecting those defaults.
use crate::test_contract::assert_supplied_fields;

macro_rules! operation {
    ($name:ident, $id:literal $(, $params:ty)?) => {
        #[tokio::test]
        async fn $name() {
            for full in [false, true] {
                let case = Case::new($id, full);
                for (status, invalid) in [(case.success_status, None), (403, None), (case.success_status, Some(b"not-json".as_slice())), (case.success_status, Some(b"{}".as_slice()))] {
                    if case.binary && invalid.is_some() { continue; }
                    let mut server = case.server(status, invalid).await;
                    let client = server.client();
                    let result = super::$name(&client, $(&serde_json::from_value::<$params>(case.input.clone()).unwrap(),)? CallOptions::default()).await;
                    if status != case.success_status {
                        assert!(matches!(result, Err(crate::Error::Http { status: 403, .. })));
                    } else if invalid == Some(b"{}".as_slice()) && case.open_json {
                        assert_eq!(serde_json::to_value(result.unwrap()).unwrap(), serde_json::json!({}));
                    } else if invalid.is_some() {
                        assert!(matches!(result, Err(crate::Error::Json(_))), "{result:?}");
                    } else {
                        let actual = serde_json::to_value(result.unwrap()).unwrap();
                        if case.binary { assert_eq!(actual, serde_json::json!([0, 255, 13, 10])); }
                        else if let Some(expected) = case.response.as_object() {
                            assert_supplied_fields(&actual, &serde_json::Value::Object(expected.clone()));
                        } else { assert_eq!(actual, case.response); }
                    }
                    case.assert_request(&mut server).await;
                }
            }
        }
    };
}

operation!(get_hypervisor_info, "getHypervisorInfo");
operation!(list_environments, "listEnvironments", ListEnvironmentsParams);
operation!(get_environment_info, "getEnvironmentInfo", GetEnvironmentInfoParams);
operation!(
    list_environment_plugins,
    "listEnvironmentPlugins",
    ListEnvironmentPluginsParams
);
operation!(list_new_environment_plugins, "listNewEnvironmentPlugins");
operation!(
    list_environment_rules,
    "listEnvironmentRules",
    ListEnvironmentRulesParams
);
operation!(
    list_environment_skills,
    "listEnvironmentSkills",
    ListEnvironmentSkillsParams
);
operation!(get_environment_skill, "getEnvironmentSkill", GetEnvironmentSkillParams);
operation!(list_catalog_rules, "listCatalogRules", ListCatalogRulesParams);
operation!(get_catalog_rule, "getCatalogRule", GetCatalogRuleParams);
operation!(list_catalog_mcps, "listCatalogMcps", ListCatalogMcpsParams);
operation!(get_catalog_mcp, "getCatalogMcp", GetCatalogMcpParams);
operation!(list_catalog_skills, "listCatalogSkills", ListCatalogSkillsParams);
operation!(get_catalog_skill, "getCatalogSkill", GetCatalogSkillParams);
operation!(list_vm_skills, "listVmSkills", ListVmSkillsParams);
operation!(list_vm_mcps, "listVmMcps", ListVmMcpsParams);
operation!(list_vm_mcp_tools, "listVmMcpTools", ListVmMcpToolsParams);
operation!(call_vm_mcp_tool, "callVmMcpTool", CallVmMcpToolParams);
operation!(refresh_vm_mcp_server, "refreshVmMcpServer", RefreshVmMcpServerParams);
operation!(get_vm_skill, "getVmSkill", GetVmSkillParams);
operation!(
    list_environment_revisions,
    "listEnvironmentRevisions",
    ListEnvironmentRevisionsParams
);
operation!(
    get_environment_revision,
    "getEnvironmentRevision",
    GetEnvironmentRevisionParams
);
operation!(
    validate_environment_toml,
    "validateEnvironmentToml",
    ValidateEnvironmentTomlParams
);
operation!(
    get_environment_readiness,
    "getEnvironmentReadiness",
    GetEnvironmentReadinessParams
);
operation!(create_environment, "createEnvironment", CreateEnvironmentParams);
operation!(change_environment, "changeEnvironment", ChangeEnvironmentParams);
operation!(promote_environment, "promoteEnvironment", PromoteEnvironmentParams);
operation!(apply_environment, "applyEnvironment", ApplyEnvironmentParams);
operation!(list_requests, "listRequests", ListRequestsParams);
operation!(get_request_info, "getRequestInfo", GetRequestInfoParams);
operation!(resolve_request, "resolveRequest", ResolveRequestParams);
operation!(create_agent_access, "createAgentAccess", CreateAgentAccessParams);
operation!(revoke_agent_access, "revokeAgentAccess", RevokeAgentAccessParams);
operation!(list_agent_access, "listAgentAccess");
operation!(get_request_status, "getRequestStatus", GetRequestStatusParams);
operation!(get_hypervisor_logs, "getHypervisorLogs", GetHypervisorLogsParams);
operation!(get_asset_status, "getAssetStatus");
operation!(
    acknowledge_browser_request,
    "acknowledgeBrowserRequest",
    AcknowledgeBrowserRequestParams
);
operation!(get_image_inventory, "getImageInventory", GetImageInventoryParams);
operation!(inject_credential, "injectCredential", InjectCredentialParams);
operation!(list_credentials, "listCredentials");
operation!(list_vm_credentials, "listVmCredentials", ListVmCredentialsParams);
operation!(rotate_credential, "rotateCredential", RotateCredentialParams);
operation!(revoke_credential, "revokeCredential", RevokeCredentialParams);
operation!(
    begin_credential_login,
    "beginCredentialLogin",
    BeginCredentialLoginParams
);
operation!(
    get_credential_login_status,
    "getCredentialLoginStatus",
    GetCredentialLoginStatusParams
);
operation!(
    request_credential_access,
    "requestCredentialAccess",
    RequestCredentialAccessParams
);
operation!(list_connections, "listConnections", ListConnectionsParams);
operation!(list_security_asks, "listSecurityAsks", ListSecurityAsksParams);
operation!(resolve_security_ask, "resolveSecurityAsk", ResolveSecurityAskParams);
operation!(
    authorize_google_connection,
    "authorizeGoogleConnection",
    AuthorizeGoogleConnectionParams
);
operation!(
    get_connection_authorization,
    "getConnectionAuthorization",
    GetConnectionAuthorizationParams
);
operation!(
    cancel_connection_authorization,
    "cancelConnectionAuthorization",
    CancelConnectionAuthorizationParams
);
operation!(get_connection, "getConnection", GetConnectionParams);
operation!(
    disconnect_connection,
    "disconnectConnection",
    DisconnectConnectionParams
);
operation!(
    list_session_credential_grants,
    "listSessionCredentialGrants",
    ListSessionCredentialGrantsParams
);
operation!(
    create_session_credential_grant,
    "createSessionCredentialGrant",
    CreateSessionCredentialGrantParams
);
operation!(
    revoke_session_credential_grant,
    "revokeSessionCredentialGrant",
    RevokeSessionCredentialGrantParams
);
operation!(run_vm, "runVm", RunVmParams);
operation!(purge_vms, "purgeVms", PurgeVmsParams);
operation!(get_panics, "getPanics", GetPanicsParams);
operation!(get_triage, "getTriage", GetTriageParams);
operation!(get_update_status, "getUpdateStatus");
operation!(update_hypervisor, "updateHypervisor", UpdateHypervisorParams);
operation!(
    check_hypervisor_update,
    "checkHypervisorUpdate",
    CheckHypervisorUpdateParams
);
operation!(create_proxy, "createProxy", CreateProxyParams);
operation!(heartbeat_proxy, "heartbeatProxy", HeartbeatProxyParams);
operation!(stop_proxy, "stopProxy", StopProxyParams);
operation!(create_network, "createNetwork", CreateNetworkParams);
operation!(list_networks, "listNetworks");
operation!(get_network, "getNetwork", GetNetworkParams);
operation!(delete_network, "deleteNetwork", DeleteNetworkParams);
operation!(attach_network_member, "attachNetworkMember", AttachNetworkMemberParams);
operation!(detach_network_member, "detachNetworkMember", DetachNetworkMemberParams);
operation!(get_network_logs, "getNetworkLogs", GetNetworkLogsParams);
operation!(create_vm, "createVm", CreateVmParams);
operation!(claim_managed_session, "claimManagedSession", ClaimManagedSessionParams);
operation!(close_managed_session, "closeManagedSession", CloseManagedSessionParams);
operation!(list_vms, "listVms");
operation!(delete_vm, "deleteVm", DeleteVmParams);
operation!(exec_vm, "execVm", ExecVmParams);
operation!(download_vm_file, "downloadVmFile", DownloadVmFileParams);
operation!(upload_vm_file, "uploadVmFile", UploadVmFileParams);
operation!(list_vm_files, "listVmFiles", ListVmFilesParams);
operation!(fork_vm, "forkVm", ForkVmParams);
operation!(get_vm_history, "getVmHistory", GetVmHistoryParams);
operation!(get_vm_event_bodies, "getVmEventBodies", GetVmEventBodiesParams);
operation!(export_vm_bodies, "exportVmBodies", ExportVmBodiesParams);
operation!(get_vm_info, "getVmInfo", GetVmInfoParams);
operation!(get_vm_readiness, "getVmReadiness", GetVmReadinessParams);
operation!(get_vm_logs, "getVmLogs", GetVmLogsParams);
operation!(pause_vm, "pauseVm", PauseVmParams);
operation!(persist_vm, "persistVm", PersistVmParams);
operation!(resume_vm, "resumeVm", ResumeVmParams);
operation!(restart_hypervisor, "restartHypervisor");
operation!(start_vm, "startVm", StartVmParams);
operation!(get_vm_stats_detail, "getVmStatsDetail", GetVmStatsDetailParams);
operation!(get_vm_stats_summary, "getVmStatsSummary", GetVmStatsSummaryParams);
operation!(get_vm_status, "getVmStatus", GetVmStatusParams);
operation!(get_vm_container, "getVmContainer", GetVmContainerParams);
operation!(list_images, "listImages", ListImagesParams);
operation!(pull_image, "pullImage", PullImageParams);
operation!(list_vm_exposures, "listVmExposures", ListVmExposuresParams);
operation!(create_vm_exposure, "createVmExposure", CreateVmExposureParams);
operation!(delete_vm_exposure, "deleteVmExposure", DeleteVmExposureParams);
operation!(
    create_vm_preview_session,
    "createVmPreviewSession",
    CreateVmPreviewSessionParams
);
operation!(
    revoke_vm_preview_sessions,
    "revokeVmPreviewSessions",
    RevokeVmPreviewSessionsParams
);
operation!(stop_vm, "stopVm", StopVmParams);
operation!(get_vm_timeline, "getVmTimeline", GetVmTimelineParams);

#[test]
fn every_contract_operation_has_http_cases() {
    let covered = include_str!("tests.rs")
        .split("\noperation!(")
        .skip(1)
        .filter_map(|call| call.split('"').nth(1).map(str::to_owned))
        .collect();
    assert_eq!(Case::operation_ids(), covered);
}

#[test]
fn typed_parameters_reject_unknown_enums_and_negative_unsigned_limits() {
    assert!(serde_json::from_value::<CreateVmParams>(serde_json::json!({})).is_err());
    assert!(serde_json::from_value::<GetVmHistoryParams>(serde_json::json!({"id":"vm","layer":"made-up"})).is_err());
    assert!(serde_json::from_value::<GetVmHistoryParams>(serde_json::json!({"id":"vm","limit":-1})).is_err());
    assert!(serde_json::from_value::<GetHypervisorLogsParams>(serde_json::json!({"name":"/tmp/secret"})).is_err());
}
