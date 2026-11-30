"""Generated from Capsem OpenAPI. Do not edit."""

from ._part000 import AgentAccessScope, AgentAccessSummary, AgentOperation, AgentSessionScope
from ._part001 import ArchivedEventBody, AssetFileState, AssetFileStatus, AssetManifestStatus
from ._part002 import AssetStatus, AuditEvent, AuditHistoryDetails, AuthorizationTransaction
from ._part003 import AuthorizeGoogleRequest, AuthorizeGoogleResponse, BodyEncoding
from ._part004 import BrowserAcknowledgeRequest, BrowserAcknowledgeResponse, BrowserRequest
from ._part005 import CapabilitySummary, CapturedContent, CapturedPayload, CaptureStatus
from ._part006 import CatalogAvailability, CatalogCompatibility, CatalogEntryMetadata
from ._part007 import CatalogEntryStatus, CatalogInfo, CatalogKind, CatalogRefreshError
from ._part008 import CatalogRuleKind, CatalogRuleParameter, CatalogRuleParameterBoolean
from ._part009 import CatalogRuleParameterChoice, CatalogRuleParameterInteger
from ._part010 import CatalogRuleParameterText, CatalogSnapshot, CatalogSourceOrigin, CatalogStatus
from ._part011 import ConnectionListResponse, ConnectionProvider, ConnectionState, ConnectionSummary
from ._part012 import ContainerSpec, ContainerState, ContainerStatusResponse, ContainerSurface
from ._part013 import ContainerSurfaceKind, CostCoverage, CreateAgentAccessRequest
from ._part014 import CreateAgentAccessResponse, CreateNetworkRequest, CreateProxyRequest
from ._part015 import CreateProxyResponse, CreateSessionGrantRequest, CredentialErrorCode
from ._part016 import CredentialEvent, CredentialEventType, CredentialInjectProvider
from ._part017 import CredentialInjectRequest, CredentialInjectResponse, CredentialOutcome
from ._part018 import CredentialStorage, DetectionLevel, DisconnectResponse, DnsEvent
from ._part019 import EnrollmentKind, EnvironmentAccessRule, EnvironmentApplyIntent
from ._part020 import EnvironmentApplyPreviewRequest, EnvironmentApplyPreviewResponse
from ._part021 import EnvironmentApplyRequest, EnvironmentApplyResponse, EnvironmentApplyTarget
from ._part022 import EnvironmentApplyTargetPreview, EnvironmentArchiveAction
from ._part023 import EnvironmentArchiveRequest, EnvironmentCapabilityDecision
from ._part024 import EnvironmentCatalogExpectation, EnvironmentCatalogPin
from ._part025 import EnvironmentCatalogSelections_EnvironmentCatalogPin
from ._part026 import EnvironmentCatalogSelections_EnvironmentCatalogPinSelectedItem
from ._part027 import EnvironmentCatalogSelections_EnvironmentCatalogSelection
from ._part028 import EnvironmentCatalogSelections_EnvironmentCatalogSelectionSelectedItem
from ._part029 import EnvironmentChangeIntent, EnvironmentChangeRequest, EnvironmentCreateRequest
from ._part030 import EnvironmentCurrentResponse, EnvironmentDetectionRule, EnvironmentDocument
from ._part031 import EnvironmentEffectiveAccessRule, EnvironmentEffectiveDetectionRule
from ._part032 import EnvironmentIdentity, EnvironmentImage, EnvironmentImageUpdateAction
from ._part033 import EnvironmentImageUpdateConstraint, EnvironmentImageUpdatePolicy
from ._part034 import EnvironmentImageUpdateRequest, EnvironmentListItem, EnvironmentListResponse
from ._part035 import EnvironmentListSummary, EnvironmentMcpDefinition
from ._part036 import EnvironmentMcpDefinitionRemote, EnvironmentMcpDefinitionSandbox
from ._part037 import EnvironmentMcpPermissions
from ._part038 import EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinition
from ._part039 import (
    EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinitionValueAlternative0,
)
from ._part040 import (
    EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinitionValueAlternative1,
)
from ._part041 import EnvironmentMcps_EnvironmentCatalogSelection_EnvironmentMcpCatalogInput
from ._part042 import EnvironmentMcps_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputValue
from ._part043 import EnvironmentMutationResponse, EnvironmentPackages, EnvironmentPluginDescriptor
from ._part044 import EnvironmentPluginDirectionState, EnvironmentPluginEntry
from ._part045 import EnvironmentPluginField, EnvironmentPluginFieldDependency
from ._part046 import EnvironmentPluginFieldValue, EnvironmentPluginListResponse
from ._part047 import EnvironmentPlugins, EnvironmentPluginSource, EnvironmentPromotionRequest
from ._part048 import EnvironmentReadinessResponse, EnvironmentReviewContent
from ._part049 import EnvironmentRevisionDetailResponse, EnvironmentRevisionListResponse
from ._part050 import EnvironmentRevisionReference, EnvironmentRevisionSummary
from ._part051 import EnvironmentRuleListResponse, EnvironmentRuleParameter, EnvironmentRuleSource
from ._part052 import EnvironmentRules_EnvironmentCatalogPin_EnvironmentAccessRule
from ._part053 import EnvironmentRules_EnvironmentCatalogPin_EnvironmentAccessRuleCustomValue
from ._part054 import EnvironmentRules_EnvironmentCatalogPin_EnvironmentDetectionRule
from ._part055 import EnvironmentRules_EnvironmentCatalogPin_EnvironmentDetectionRuleCustomValue
from ._part056 import EnvironmentRules_EnvironmentCatalogSelection_EnvironmentAccessRule
from ._part057 import EnvironmentRules_EnvironmentCatalogSelection_EnvironmentAccessRuleCustomValue
from ._part058 import EnvironmentRules_EnvironmentCatalogSelection_EnvironmentDetectionRule
from ._part059 import (
    EnvironmentRules_EnvironmentCatalogSelection_EnvironmentDetectionRuleCustomValue,
)
from ._part060 import EnvironmentSandboxTarget, EnvironmentSavedChangeTiming, EnvironmentSavedDiff
from ._part061 import EnvironmentSavedSettingChange, EnvironmentSecretBinding
from ._part062 import EnvironmentSkillAvailability, EnvironmentSkillDetailResponse
from ._part063 import EnvironmentSkillListResponse, EnvironmentSkillSummary
from ._part064 import (
    EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInput,
)
from ._part065 import (
    EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputImage,
)
from ._part066 import (
    EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputRepositoriesItem,
)
from ._part067 import (
    EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinition,
)
from ._part068 import (
    EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionImage,
)
from ._part069 import (
    EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionRepositoriesItem,
)
from ._part070 import EnvironmentStartup, EnvironmentTomlValidationRequest
from ._part071 import EnvironmentTomlValidationResponse, ErrorCode, ErrorEvent, ErrorResponse
from ._part072 import EventBodiesResponse, EventBody, ExecHistoryDetails, ExecOutput
from ._part073 import ExecOutputEncoding, ExecRequest, ExecResponse, ExecSource, ExecTarget
from ._part074 import ExposureAccess, ExposureInfo, ExposureListResponse, ExposureRequest
from ._part075 import ExposureTarget, FileActionCount, FileEntryType, FileEvent, FileEventAction
from ._part076 import FileListEntry, FileListResponse, ForkRequest, ForkResponse, GrantState
from ._part077 import HistoryDetails, HistoryEntry, HistoryLayer, HistoryLayerFilter
from ._part078 import HistoryResponse, HostLogSource, HostLogsResponse, HostTriageResponse
from ._part079 import HttpEvent, HypervisorInfo, ImageApp, ImageCacheState, ImageDownloadPhase
from ._part080 import ImageDownloadProgress, ImageEvidence, ImageEvidenceKind, ImageInfo
from ._part081 import ImageInterface, ImageInventoryResponse, ImageListResponse, ImagePackage
from ._part082 import ImagePackageInventory, ImagePullRequest, ImagePullResponse, ImageSurface
from ._part083 import ImageTool, Interaction, InteractionBlock, InteractionBlockKind
from ._part084 import InteractionBody, InteractionContent, InteractionMessage
from ._part085 import InteractionMessageKind, InteractionReport, InteractionRequest
from ._part086 import InteractionRequestKind, InteractionRole, InteractionToolCall
from ._part087 import InteractionToolCallKind, InteractionToolResult, InteractionToolResultKind
from ._part088 import JsonContent, JsonContentKind, ListResponse, LocalCredentialAuthority
from ._part089 import LogsResponse, ManagedSessionClaimRequest, ManagedSessionClaimResponse
from ._part090 import ManagedSessionCloseRequest, ManagedSessionCloseResponse
from ._part091 import ManagedSessionClosedState, ManagedSessionCreate, ManagedSessionErrorCode
from ._part092 import ManagedSessionFailure, ManagedSessionOutcome, ManagedSessionOwnership
from ._part093 import ManagedSessionState, MaterialClass, McpCatalogDefinition
from ._part094 import McpCatalogDefinitionRemote, McpCatalogDefinitionSandbox
from ._part095 import McpCatalogDetailResponse, McpCatalogKind, McpCatalogListResponse
from ._part096 import McpCatalogRequirement, McpCatalogSummary, McpPublishedTool, McpUsage
from ._part097 import ModelEvent, ModelUsage, NetworkDecision, NetworkInfo, NetworkListResponse
from ._part098 import NetworkLogEvent, NetworkLogsResponse, NetworkMemberInfo, NetworkMemberState
from ._part099 import NetworkProtocol, PanicEvent, PanicsResponse, PersistRequest, PersistResponse
from ._part100 import PiiFilterConfiguration, PluginConfiguration_CredentialBrokerOptions
from ._part101 import PluginConfiguration_CredentialBrokerOptionsOptions
from ._part102 import PluginConfiguration_DummyPostAllowOptions
from ._part103 import PluginConfiguration_DummyPostAllowOptionsMode
from ._part104 import PluginConfiguration_DummyPostAllowOptionsOptions
from ._part105 import PluginConfiguration_DummyPreEicarOptions
from ._part106 import PluginConfiguration_DummyPreEicarOptionsMode
from ._part107 import PluginConfiguration_DummyPreEicarOptionsOptions
from ._part108 import PluginConfiguration_LogSanitizerOptions
from ._part109 import PluginConfiguration_LogSanitizerOptionsOptions
from ._part110 import PluginConfiguration_PiiFilterOptions, PluginConfiguration_PiiFilterOptionsMode
from ._part111 import PluginConfiguration_PiiFilterOptionsOptions
from ._part112 import PluginConfiguration_SecretExfiltrationOptions
from ._part113 import PluginConfiguration_SecretExfiltrationOptionsMode
from ._part114 import PluginConfiguration_SecretExfiltrationOptionsOptions
from ._part115 import PluginConfiguration_Utf8GuardOptions, PluginConfiguration_Utf8GuardOptionsMode
from ._part116 import PluginConfiguration_Utf8GuardOptionsOptions, PluginControlGroup
from ._part117 import PluginDetailCapability, PluginDirection, PluginEventFamily, PluginId
from ._part118 import PluginStage, PreviewSessionResponse, PreviewSessionsRevokedResponse
from ._part119 import ProcessEvent, ProviderRevocationState, ProvisionRequest, ProvisionResponse
from ._part120 import ProxyHeartbeatResponse, ProxyLeaseRequest, PurgeRequest, PurgeResponse
from ._part121 import RawContent, RawContentKind, RawContentReason, RegistryAccess
from ._part122 import RequestApplicationComposition, RequestApplicationState, RequestDecision
from ._part123 import RequestDecisionDetails, RequestDetailResponse, RequestKind
from ._part124 import RequestListResponse, RequestResolveRequest, RequestReviewAvailability
from ._part125 import RequestState, RequestSummary, RequestTargetApplication, ResourceSummary
from ._part126 import RestartAuthentication, RestartResponse, RestartStatus
from ._part127 import RevokedCredentialAuthority, RevokeSessionGrantResponse, RuleCatalogDefinition
from ._part128 import RuleCatalogDefinitionAccess, RuleCatalogDefinitionDetection
from ._part129 import RuleCatalogDetailResponse, RuleCatalogListResponse, RuleCatalogSummary
from ._part130 import RunRequest, SandboxEnvironment, SandboxInfo, ScopeProfileSummary
from ._part131 import SecurityAskDecision, SecurityAskListResponse, SecurityAskRequest
from ._part132 import SecurityAskResolveRequest, SecurityAskStatus, SecurityPluginMode
from ._part133 import SecurityRuleAction, ServiceAvailability, ServiceManager, SessionDbStatus
from ._part134 import SessionGrantListResponse, SessionGrantSummary, SkillCatalogDetailResponse
from ._part135 import SkillCatalogListResponse, SlowOpEvent, StopProxyResponse, StopResponse
from ._part136 import StorageDiagnostics, StreamControl, StreamControlCloseStdin, StreamControlFocus
from ._part137 import StreamControlResize, StreamControlStart, StreamKind, StreamStatus
from ._part138 import StreamStatusError, StreamStatusExit, StreamStatusStarted, StreamStatusTerminal
from ._part139 import SupplyChainChannelEvidence, SupplyChainEvidence, SupplyChainManifestEvidence
from ._part140 import SupplyChainReference, TerminalCursor, TerminalEvent, TerminalEventKind
from ._part141 import TerminalModes, TerminalNotification, TerminalState, TerminalSummary
from ._part142 import TextContent, TextContentKind, TimelineEvent, TimelineLayer, TimelineReference
from ._part143 import TimelineResponse, TimelineStatus, ToolDecision, ToolEvent, ToolOrigin
from ._part144 import TransactionState, TriageResponse, UpdateActionResponse, UpdateActionStatus
from ._part145 import UpdateApplyRequest, UpdateCheckRequest, UpdateCommandPlan
from ._part146 import UpdateCompatibilityState, UpdateStatusResponse, UpdateTrackState
from ._part147 import UpdateTrackStatus, UploadResponse, ValidationStatus, Value, VmAction
from ._part148 import VmActionResponse, VmAiInfo, VmFilesInfo, VmLifecycleIntent
from ._part149 import VmLifecycleSelection, VmLifecycleState, VmMcpRefreshResponse, VmMcpServer
from ._part150 import VmMcpServerKind, VmMcpServersResponse, VmMcpTool, VmMcpToolsResponse
from ._part151 import VmNetworkInfo, VmReadinessResponse, VmSkillDetailResponse, VmSkillListResponse
from ._part152 import VmStartRequest, VmStatsDetailResponse, VmStatsSummaryResponse
from ._part153 import VmStatusResponse, VmSummary, Widget

__all__ = [
    'AgentAccessScope', 'AgentAccessSummary', 'AgentOperation', 'AgentSessionScope', 'ArchivedEventBody',
    'AssetFileState', 'AssetFileStatus', 'AssetManifestStatus', 'AssetStatus', 'AuditEvent', 'AuditHistoryDetails',
    'AuthorizationTransaction', 'AuthorizeGoogleRequest', 'AuthorizeGoogleResponse', 'BodyEncoding',
    'BrowserAcknowledgeRequest', 'BrowserAcknowledgeResponse', 'BrowserRequest', 'CapabilitySummary', 'CaptureStatus',
    'CapturedContent', 'CapturedPayload', 'CatalogAvailability', 'CatalogCompatibility', 'CatalogEntryMetadata',
    'CatalogEntryStatus', 'CatalogInfo', 'CatalogKind', 'CatalogRefreshError', 'CatalogRuleKind',
    'CatalogRuleParameter', 'CatalogRuleParameterBoolean', 'CatalogRuleParameterChoice', 'CatalogRuleParameterInteger',
    'CatalogRuleParameterText', 'CatalogSnapshot', 'CatalogSourceOrigin', 'CatalogStatus', 'ConnectionListResponse',
    'ConnectionProvider', 'ConnectionState', 'ConnectionSummary', 'ContainerSpec', 'ContainerState',
    'ContainerStatusResponse', 'ContainerSurface', 'ContainerSurfaceKind', 'CostCoverage', 'CreateAgentAccessRequest',
    'CreateAgentAccessResponse', 'CreateNetworkRequest', 'CreateProxyRequest', 'CreateProxyResponse',
    'CreateSessionGrantRequest', 'CredentialErrorCode', 'CredentialEvent', 'CredentialEventType',
    'CredentialInjectProvider', 'CredentialInjectRequest', 'CredentialInjectResponse', 'CredentialOutcome',
    'CredentialStorage', 'DetectionLevel', 'DisconnectResponse', 'DnsEvent', 'EnrollmentKind', 'EnvironmentAccessRule',
    'EnvironmentApplyIntent', 'EnvironmentApplyPreviewRequest', 'EnvironmentApplyPreviewResponse',
    'EnvironmentApplyRequest', 'EnvironmentApplyResponse', 'EnvironmentApplyTarget', 'EnvironmentApplyTargetPreview',
    'EnvironmentArchiveAction', 'EnvironmentArchiveRequest', 'EnvironmentCapabilityDecision',
    'EnvironmentCatalogExpectation', 'EnvironmentCatalogPin', 'EnvironmentCatalogSelections_EnvironmentCatalogPin',
    'EnvironmentCatalogSelections_EnvironmentCatalogPinSelectedItem',
    'EnvironmentCatalogSelections_EnvironmentCatalogSelection',
    'EnvironmentCatalogSelections_EnvironmentCatalogSelectionSelectedItem', 'EnvironmentChangeIntent',
    'EnvironmentChangeRequest', 'EnvironmentCreateRequest', 'EnvironmentCurrentResponse', 'EnvironmentDetectionRule',
    'EnvironmentDocument', 'EnvironmentEffectiveAccessRule', 'EnvironmentEffectiveDetectionRule', 'EnvironmentIdentity',
    'EnvironmentImage', 'EnvironmentImageUpdateAction', 'EnvironmentImageUpdateConstraint',
    'EnvironmentImageUpdatePolicy', 'EnvironmentImageUpdateRequest', 'EnvironmentListItem', 'EnvironmentListResponse',
    'EnvironmentListSummary', 'EnvironmentMcpDefinition', 'EnvironmentMcpDefinitionRemote',
    'EnvironmentMcpDefinitionSandbox', 'EnvironmentMcpPermissions',
    'EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinition',
    'EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinitionValueAlternative0',
    'EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinitionValueAlternative1',
    'EnvironmentMcps_EnvironmentCatalogSelection_EnvironmentMcpCatalogInput',
    'EnvironmentMcps_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputValue', 'EnvironmentMutationResponse',
    'EnvironmentPackages', 'EnvironmentPluginDescriptor', 'EnvironmentPluginDirectionState', 'EnvironmentPluginEntry',
    'EnvironmentPluginField', 'EnvironmentPluginFieldDependency', 'EnvironmentPluginFieldValue',
    'EnvironmentPluginListResponse', 'EnvironmentPluginSource', 'EnvironmentPlugins', 'EnvironmentPromotionRequest',
    'EnvironmentReadinessResponse', 'EnvironmentReviewContent', 'EnvironmentRevisionDetailResponse',
    'EnvironmentRevisionListResponse', 'EnvironmentRevisionReference', 'EnvironmentRevisionSummary',
    'EnvironmentRuleListResponse', 'EnvironmentRuleParameter', 'EnvironmentRuleSource',
    'EnvironmentRules_EnvironmentCatalogPin_EnvironmentAccessRule',
    'EnvironmentRules_EnvironmentCatalogPin_EnvironmentAccessRuleCustomValue',
    'EnvironmentRules_EnvironmentCatalogPin_EnvironmentDetectionRule',
    'EnvironmentRules_EnvironmentCatalogPin_EnvironmentDetectionRuleCustomValue',
    'EnvironmentRules_EnvironmentCatalogSelection_EnvironmentAccessRule',
    'EnvironmentRules_EnvironmentCatalogSelection_EnvironmentAccessRuleCustomValue',
    'EnvironmentRules_EnvironmentCatalogSelection_EnvironmentDetectionRule',
    'EnvironmentRules_EnvironmentCatalogSelection_EnvironmentDetectionRuleCustomValue', 'EnvironmentSandboxTarget',
    'EnvironmentSavedChangeTiming', 'EnvironmentSavedDiff', 'EnvironmentSavedSettingChange', 'EnvironmentSecretBinding',
    'EnvironmentSkillAvailability', 'EnvironmentSkillDetailResponse', 'EnvironmentSkillListResponse',
    'EnvironmentSkillSummary',
    'EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInput',
    'EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputImage',
    'EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputRepositoriesItem',
    'EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinition',
    'EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionImage',
    'EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionRepositoriesItem',
    'EnvironmentStartup', 'EnvironmentTomlValidationRequest', 'EnvironmentTomlValidationResponse', 'ErrorCode',
    'ErrorEvent', 'ErrorResponse', 'EventBodiesResponse', 'EventBody', 'ExecHistoryDetails', 'ExecOutput',
    'ExecOutputEncoding', 'ExecRequest', 'ExecResponse', 'ExecSource', 'ExecTarget', 'ExposureAccess', 'ExposureInfo',
    'ExposureListResponse', 'ExposureRequest', 'ExposureTarget', 'FileActionCount', 'FileEntryType', 'FileEvent',
    'FileEventAction', 'FileListEntry', 'FileListResponse', 'ForkRequest', 'ForkResponse', 'GrantState',
    'HistoryDetails', 'HistoryEntry', 'HistoryLayer', 'HistoryLayerFilter', 'HistoryResponse', 'HostLogSource',
    'HostLogsResponse', 'HostTriageResponse', 'HttpEvent', 'HypervisorInfo', 'ImageApp', 'ImageCacheState',
    'ImageDownloadPhase', 'ImageDownloadProgress', 'ImageEvidence', 'ImageEvidenceKind', 'ImageInfo', 'ImageInterface',
    'ImageInventoryResponse', 'ImageListResponse', 'ImagePackage', 'ImagePackageInventory', 'ImagePullRequest',
    'ImagePullResponse', 'ImageSurface', 'ImageTool', 'Interaction', 'InteractionBlock', 'InteractionBlockKind',
    'InteractionBody', 'InteractionContent', 'InteractionMessage', 'InteractionMessageKind', 'InteractionReport',
    'InteractionRequest', 'InteractionRequestKind', 'InteractionRole', 'InteractionToolCall', 'InteractionToolCallKind',
    'InteractionToolResult', 'InteractionToolResultKind', 'JsonContent', 'JsonContentKind', 'ListResponse',
    'LocalCredentialAuthority', 'LogsResponse', 'ManagedSessionClaimRequest', 'ManagedSessionClaimResponse',
    'ManagedSessionCloseRequest', 'ManagedSessionCloseResponse', 'ManagedSessionClosedState', 'ManagedSessionCreate',
    'ManagedSessionErrorCode', 'ManagedSessionFailure', 'ManagedSessionOutcome', 'ManagedSessionOwnership',
    'ManagedSessionState', 'MaterialClass', 'McpCatalogDefinition', 'McpCatalogDefinitionRemote',
    'McpCatalogDefinitionSandbox', 'McpCatalogDetailResponse', 'McpCatalogKind', 'McpCatalogListResponse',
    'McpCatalogRequirement', 'McpCatalogSummary', 'McpPublishedTool', 'McpUsage', 'ModelEvent', 'ModelUsage',
    'NetworkDecision', 'NetworkInfo', 'NetworkListResponse', 'NetworkLogEvent', 'NetworkLogsResponse',
    'NetworkMemberInfo', 'NetworkMemberState', 'NetworkProtocol', 'PanicEvent', 'PanicsResponse', 'PersistRequest',
    'PersistResponse', 'PiiFilterConfiguration', 'PluginConfiguration_CredentialBrokerOptions',
    'PluginConfiguration_CredentialBrokerOptionsOptions', 'PluginConfiguration_DummyPostAllowOptions',
    'PluginConfiguration_DummyPostAllowOptionsMode', 'PluginConfiguration_DummyPostAllowOptionsOptions',
    'PluginConfiguration_DummyPreEicarOptions', 'PluginConfiguration_DummyPreEicarOptionsMode',
    'PluginConfiguration_DummyPreEicarOptionsOptions', 'PluginConfiguration_LogSanitizerOptions',
    'PluginConfiguration_LogSanitizerOptionsOptions', 'PluginConfiguration_PiiFilterOptions',
    'PluginConfiguration_PiiFilterOptionsMode', 'PluginConfiguration_PiiFilterOptionsOptions',
    'PluginConfiguration_SecretExfiltrationOptions', 'PluginConfiguration_SecretExfiltrationOptionsMode',
    'PluginConfiguration_SecretExfiltrationOptionsOptions', 'PluginConfiguration_Utf8GuardOptions',
    'PluginConfiguration_Utf8GuardOptionsMode', 'PluginConfiguration_Utf8GuardOptionsOptions', 'PluginControlGroup',
    'PluginDetailCapability', 'PluginDirection', 'PluginEventFamily', 'PluginId', 'PluginStage',
    'PreviewSessionResponse', 'PreviewSessionsRevokedResponse', 'ProcessEvent', 'ProviderRevocationState',
    'ProvisionRequest', 'ProvisionResponse', 'ProxyHeartbeatResponse', 'ProxyLeaseRequest', 'PurgeRequest',
    'PurgeResponse', 'RawContent', 'RawContentKind', 'RawContentReason', 'RegistryAccess',
    'RequestApplicationComposition', 'RequestApplicationState', 'RequestDecision', 'RequestDecisionDetails',
    'RequestDetailResponse', 'RequestKind', 'RequestListResponse', 'RequestResolveRequest', 'RequestReviewAvailability',
    'RequestState', 'RequestSummary', 'RequestTargetApplication', 'ResourceSummary', 'RestartAuthentication',
    'RestartResponse', 'RestartStatus', 'RevokeSessionGrantResponse', 'RevokedCredentialAuthority',
    'RuleCatalogDefinition', 'RuleCatalogDefinitionAccess', 'RuleCatalogDefinitionDetection',
    'RuleCatalogDetailResponse', 'RuleCatalogListResponse', 'RuleCatalogSummary', 'RunRequest', 'SandboxEnvironment',
    'SandboxInfo', 'ScopeProfileSummary', 'SecurityAskDecision', 'SecurityAskListResponse', 'SecurityAskRequest',
    'SecurityAskResolveRequest', 'SecurityAskStatus', 'SecurityPluginMode', 'SecurityRuleAction', 'ServiceAvailability',
    'ServiceManager', 'SessionDbStatus', 'SessionGrantListResponse', 'SessionGrantSummary',
    'SkillCatalogDetailResponse', 'SkillCatalogListResponse', 'SlowOpEvent', 'StopProxyResponse', 'StopResponse',
    'StorageDiagnostics', 'StreamControl', 'StreamControlCloseStdin', 'StreamControlFocus', 'StreamControlResize',
    'StreamControlStart', 'StreamKind', 'StreamStatus', 'StreamStatusError', 'StreamStatusExit', 'StreamStatusStarted',
    'StreamStatusTerminal', 'SupplyChainChannelEvidence', 'SupplyChainEvidence', 'SupplyChainManifestEvidence',
    'SupplyChainReference', 'TerminalCursor', 'TerminalEvent', 'TerminalEventKind', 'TerminalModes',
    'TerminalNotification', 'TerminalState', 'TerminalSummary', 'TextContent', 'TextContentKind', 'TimelineEvent',
    'TimelineLayer', 'TimelineReference', 'TimelineResponse', 'TimelineStatus', 'ToolDecision', 'ToolEvent',
    'ToolOrigin', 'TransactionState', 'TriageResponse', 'UpdateActionResponse', 'UpdateActionStatus',
    'UpdateApplyRequest', 'UpdateCheckRequest', 'UpdateCommandPlan', 'UpdateCompatibilityState', 'UpdateStatusResponse',
    'UpdateTrackState', 'UpdateTrackStatus', 'UploadResponse', 'ValidationStatus', 'Value', 'VmAction',
    'VmActionResponse', 'VmAiInfo', 'VmFilesInfo', 'VmLifecycleIntent', 'VmLifecycleSelection', 'VmLifecycleState',
    'VmMcpRefreshResponse', 'VmMcpServer', 'VmMcpServerKind', 'VmMcpServersResponse', 'VmMcpTool', 'VmMcpToolsResponse',
    'VmNetworkInfo', 'VmReadinessResponse', 'VmSkillDetailResponse', 'VmSkillListResponse', 'VmStartRequest',
    'VmStatsDetailResponse', 'VmStatsSummaryResponse', 'VmStatusResponse', 'VmSummary', 'Widget',
]
