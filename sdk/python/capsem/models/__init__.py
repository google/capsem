"""Generated from Capsem OpenAPI. Do not edit."""

from ._part000 import AgentAccessListResponse, AgentAccessScope, AgentAccessSummary, AgentOperation
from ._part001 import AgentSessionScope, ArchivedEventBody, AssetFileState, AssetFileStatus
from ._part002 import AssetManifestStatus, AssetStatus, AuditEvent, AuditHistoryDetails
from ._part003 import AuthorizationTransaction, AuthorizeGoogleRequest, AuthorizeGoogleResponse
from ._part004 import BodyEncoding, BrowserAcknowledgeRequest, BrowserAcknowledgeResponse
from ._part005 import BrowserRequest, CapabilitySummary, CapturedContent, CaptureStatus
from ._part006 import CapturedPayload, CatalogAvailability, CatalogCompatibility
from ._part007 import CatalogEntryMetadata, CatalogEntryStatus, CatalogInfo, CatalogKind
from ._part008 import CatalogRefreshError, CatalogRuleKind, CatalogRuleParameter
from ._part009 import CatalogRuleParameterBoolean, CatalogRuleParameterChoice
from ._part010 import CatalogRuleParameterInteger, CatalogRuleParameterText, CatalogSnapshot
from ._part011 import CatalogSourceOrigin, CatalogStatus, ConnectionListResponse, ConnectionProvider
from ._part012 import ConnectionState, ConnectionSummary, ContainerSpec, ContainerState
from ._part013 import ContainerStatusResponse, ContainerSurface, ContainerSurfaceKind, CostCoverage
from ._part014 import CreateAgentAccessRequest, CreateAgentAccessResponse, CreateNetworkRequest
from ._part015 import CreateProxyRequest, CreateProxyResponse, CreateSessionGrantRequest
from ._part016 import CredentialAccessRequest, CredentialAccessResponse
from ._part017 import CredentialAccessResponseGranted, CredentialAccessResponseReview
from ._part018 import CredentialBindingMetadata, CredentialBindingResponse, CredentialErrorCode
from ._part019 import CredentialEvent, CredentialEventType, CredentialHttpBinding
from ._part020 import CredentialInjectRequest, CredentialInjectResponse, CredentialInventoryResponse
from ._part021 import CredentialLoginRequest, CredentialLoginStarted, CredentialLoginStatus
from ._part022 import CredentialLoginStatusFailed, CredentialLoginStatusPending
from ._part023 import CredentialLoginStatusRegistered, CredentialOutcome, CredentialRotateRequest
from ._part024 import CredentialStorage, DetectionLevel, DisconnectResponse, DnsEvent
from ._part025 import EnrollmentKind, EnvironmentAccessRule, EnvironmentApplyIntent
from ._part026 import EnvironmentApplyPreviewRequest, EnvironmentApplyPreviewResponse
from ._part027 import EnvironmentApplyRequest, EnvironmentApplyResponse, EnvironmentApplyTarget
from ._part028 import EnvironmentApplyTargetPreview, EnvironmentArchiveAction
from ._part029 import EnvironmentArchiveRequest, EnvironmentCapabilityDecision
from ._part030 import EnvironmentCatalogExpectation, EnvironmentCatalogPin
from ._part031 import EnvironmentCatalogSelections_EnvironmentCatalogPin
from ._part032 import EnvironmentCatalogSelections_EnvironmentCatalogPinSelectedItem
from ._part033 import EnvironmentCatalogSelections_EnvironmentCatalogSelection
from ._part034 import EnvironmentCatalogSelections_EnvironmentCatalogSelectionSelectedItem
from ._part035 import EnvironmentChangeIntent, EnvironmentChangeRequest, EnvironmentCreateRequest
from ._part036 import EnvironmentCurrentResponse, EnvironmentDetectionRule, EnvironmentDocument
from ._part037 import EnvironmentEffectiveAccessRule, EnvironmentEffectiveDetectionRule
from ._part038 import EnvironmentIdentity, EnvironmentImage, EnvironmentImageUpdateAction
from ._part039 import EnvironmentImageUpdateConstraint, EnvironmentImageUpdatePolicy
from ._part040 import EnvironmentImageUpdateRequest, EnvironmentListItem, EnvironmentListResponse
from ._part041 import EnvironmentListSummary, EnvironmentMcpDefinition
from ._part042 import EnvironmentMcpDefinitionRemote, EnvironmentMcpDefinitionSandbox
from ._part043 import EnvironmentMcpPermissions
from ._part044 import EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinition
from ._part045 import (
    EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinitionValueAlternative0,
)
from ._part046 import (
    EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinitionValueAlternative1,
)
from ._part047 import EnvironmentMcps_EnvironmentCatalogSelection_EnvironmentMcpCatalogInput
from ._part048 import EnvironmentMcps_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputValue
from ._part049 import EnvironmentMutationResponse, EnvironmentPackages, EnvironmentPluginDescriptor
from ._part050 import EnvironmentPluginDirectionState, EnvironmentPluginEntry
from ._part051 import EnvironmentPluginField, EnvironmentPluginFieldDependency
from ._part052 import EnvironmentPluginFieldValue, EnvironmentPluginListResponse
from ._part053 import EnvironmentPlugins, EnvironmentPluginSource, EnvironmentPromotionRequest
from ._part054 import EnvironmentReadinessResponse, EnvironmentReviewContent
from ._part055 import EnvironmentRevisionDetailResponse, EnvironmentRevisionListResponse
from ._part056 import EnvironmentRevisionReference, EnvironmentRevisionSummary
from ._part057 import EnvironmentRuleListResponse, EnvironmentRuleParameter, EnvironmentRuleSource
from ._part058 import EnvironmentRules_EnvironmentCatalogPin_EnvironmentAccessRule
from ._part059 import EnvironmentRules_EnvironmentCatalogPin_EnvironmentAccessRuleCustomValue
from ._part060 import EnvironmentRules_EnvironmentCatalogPin_EnvironmentDetectionRule
from ._part061 import EnvironmentRules_EnvironmentCatalogPin_EnvironmentDetectionRuleCustomValue
from ._part062 import EnvironmentRules_EnvironmentCatalogSelection_EnvironmentAccessRule
from ._part063 import EnvironmentRules_EnvironmentCatalogSelection_EnvironmentAccessRuleCustomValue
from ._part064 import EnvironmentRules_EnvironmentCatalogSelection_EnvironmentDetectionRule
from ._part065 import (
    EnvironmentRules_EnvironmentCatalogSelection_EnvironmentDetectionRuleCustomValue,
)
from ._part066 import EnvironmentSandboxTarget, EnvironmentSavedChangeTiming, EnvironmentSavedDiff
from ._part067 import EnvironmentSavedSettingChange, EnvironmentSecretBinding
from ._part068 import EnvironmentSecretSandbox, EnvironmentSkillAvailability
from ._part069 import EnvironmentSkillDetailResponse, EnvironmentSkillListResponse
from ._part070 import EnvironmentSkillSummary
from ._part071 import (
    EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInput,
)
from ._part072 import (
    EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputImage,
)
from ._part073 import (
    EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputRepositoriesItem,
)
from ._part074 import (
    EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinition,
)
from ._part075 import (
    EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionImage,
)
from ._part076 import (
    EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionRepositoriesItem,
)
from ._part077 import EnvironmentStartup, EnvironmentTomlValidationRequest
from ._part078 import EnvironmentTomlValidationResponse, ErrorCode, ErrorEvent, ErrorResponse
from ._part079 import EventBodiesResponse, EventBody, ExecHistoryDetails, ExecOutput
from ._part080 import ExecOutputEncoding, ExecRequest, ExecResponse, ExecSource, ExecTarget
from ._part081 import ExposureAccess, ExposureInfo, ExposureListResponse, ExposureRequest
from ._part082 import ExposureTarget, FileActionCount, FileEntryType, FileEvent, FileEventAction
from ._part083 import FileListEntry, FileListResponse, ForkRequest, ForkResponse, GrantState
from ._part084 import HistoryDetails, HistoryEntry, HistoryLayer, HistoryLayerFilter
from ._part085 import HistoryResponse, HostLogSource, HostLogsResponse, HostTriageResponse
from ._part086 import HttpCredentialPlacement, HttpCredentialPlacementHeader
from ._part087 import HttpCredentialPlacementQuery, HttpEvent, HypervisorInfo, ImageApp
from ._part088 import ImageCacheState, ImageDownloadPhase, ImageDownloadProgress, ImageEvidence
from ._part089 import ImageEvidenceKind, ImageInfo, ImageInterface, ImageInventoryResponse
from ._part090 import ImageListResponse, ImagePackage, ImagePackageInventory, ImagePullRequest
from ._part091 import ImagePullResponse, ImageSurface, ImageTool, Interaction, InteractionBlock
from ._part092 import InteractionBlockKind, InteractionBody, InteractionContent, InteractionMessage
from ._part093 import InteractionMessageKind, InteractionReport, InteractionRequest
from ._part094 import InteractionRequestKind, InteractionRole, InteractionToolCall
from ._part095 import InteractionToolCallKind, InteractionToolResult, InteractionToolResultKind
from ._part096 import JsonContent, JsonContentKind, ListResponse, LocalCredentialAuthority
from ._part097 import LogsResponse, ManagedSessionClaimRequest, ManagedSessionClaimResponse
from ._part098 import ManagedSessionCloseRequest, ManagedSessionCloseResponse
from ._part099 import ManagedSessionClosedState, ManagedSessionCreate, ManagedSessionErrorCode
from ._part100 import ManagedSessionFailure, ManagedSessionOutcome, ManagedSessionOwnership
from ._part101 import ManagedSessionState, MaterialClass, McpCatalogDefinition
from ._part102 import McpCatalogDefinitionRemote, McpCatalogDefinitionSandbox
from ._part103 import McpCatalogDetailResponse, McpCatalogKind, McpCatalogListResponse
from ._part104 import McpCatalogRequirement, McpCatalogSummary, McpPublishedTool, McpUsage
from ._part105 import ModelEvent, ModelUsage, NetworkDecision, NetworkInfo, NetworkListResponse
from ._part106 import NetworkLogEvent, NetworkLogsResponse, NetworkMemberInfo, NetworkMemberState
from ._part107 import NetworkProtocol, PanicEvent, PanicsResponse, PersistRequest, PersistResponse
from ._part108 import PiiFilterConfiguration, PluginConfiguration_CredentialBrokerOptions
from ._part109 import PluginConfiguration_CredentialBrokerOptionsOptions
from ._part110 import PluginConfiguration_DummyPostAllowOptions
from ._part111 import PluginConfiguration_DummyPostAllowOptionsMode
from ._part112 import PluginConfiguration_DummyPostAllowOptionsOptions
from ._part113 import PluginConfiguration_DummyPreEicarOptions
from ._part114 import PluginConfiguration_DummyPreEicarOptionsMode
from ._part115 import PluginConfiguration_DummyPreEicarOptionsOptions
from ._part116 import PluginConfiguration_LogSanitizerOptions
from ._part117 import PluginConfiguration_LogSanitizerOptionsOptions
from ._part118 import PluginConfiguration_PiiFilterOptions, PluginConfiguration_PiiFilterOptionsMode
from ._part119 import PluginConfiguration_PiiFilterOptionsOptions
from ._part120 import PluginConfiguration_SecretExfiltrationOptions
from ._part121 import PluginConfiguration_SecretExfiltrationOptionsMode
from ._part122 import PluginConfiguration_SecretExfiltrationOptionsOptions
from ._part123 import PluginConfiguration_Utf8GuardOptions, PluginConfiguration_Utf8GuardOptionsMode
from ._part124 import PluginConfiguration_Utf8GuardOptionsOptions, PluginControlGroup
from ._part125 import PluginDetailCapability, PluginDirection, PluginEventFamily, PluginId
from ._part126 import PluginStage, PreviewSessionResponse, PreviewSessionsRevokedResponse
from ._part127 import ProcessEvent, ProviderRevocationState, ProvisionRequest, ProvisionResponse
from ._part128 import ProxyHeartbeatResponse, ProxyLeaseRequest, PurgeRequest, PurgeResponse
from ._part129 import RawContent, RawContentKind, RawContentReason, RegistryAccess
from ._part130 import RequestApplicationComposition, RequestApplicationState, RequestDecision
from ._part131 import RequestDecisionDetails, RequestDetailResponse, RequestKind
from ._part132 import RequestListResponse, RequestResolveRequest, RequestReviewAvailability
from ._part133 import RequestState, RequestSummary, RequestTargetApplication, ResourceSummary
from ._part134 import RestartAuthentication, RestartResponse, RestartStatus
from ._part135 import RevokedCredentialAuthority, RevokeSessionGrantResponse, RuleCatalogDefinition
from ._part136 import RuleCatalogDefinitionAccess, RuleCatalogDefinitionDetection
from ._part137 import RuleCatalogDetailResponse, RuleCatalogListResponse, RuleCatalogSummary
from ._part138 import RunRequest, SandboxEnvironment, SandboxInfo, ScopeProfileSummary
from ._part139 import SecurityAskDecision, SecurityAskListResponse, SecurityAskRequest
from ._part140 import SecurityAskResolveRequest, SecurityAskStatus, SecurityPluginMode
from ._part141 import SecurityRuleAction, ServiceAvailability, ServiceManager, SessionDbStatus
from ._part142 import SessionGrantListResponse, SessionGrantSummary, SkillCatalogDetailResponse
from ._part143 import SkillCatalogListResponse, SlowOpEvent, StopProxyResponse, StopResponse
from ._part144 import StorageDiagnostics, StreamControl, StreamControlCloseStdin, StreamControlFocus
from ._part145 import StreamControlResize, StreamControlStart, StreamKind, StreamStatus
from ._part146 import StreamStatusError, StreamStatusExit, StreamStatusStarted, StreamStatusTerminal
from ._part147 import SupplyChainChannelEvidence, SupplyChainEvidence, SupplyChainManifestEvidence
from ._part148 import SupplyChainReference, TerminalCursor, TerminalEvent, TerminalEventKind
from ._part149 import TerminalModes, TerminalNotification, TerminalState, TerminalSummary
from ._part150 import TextContent, TextContentKind, TimelineEvent, TimelineLayer, TimelineReference
from ._part151 import TimelineResponse, TimelineStatus, ToolDecision, ToolEvent, ToolOrigin
from ._part152 import TransactionState, TriageResponse, UpdateActionResponse, UpdateActionStatus
from ._part153 import UpdateApplyRequest, UpdateCheckRequest, UpdateCommandPlan
from ._part154 import UpdateCompatibilityState, UpdateStatusResponse, UpdateTrackState
from ._part155 import UpdateTrackStatus, UploadResponse, ValidationStatus, Value, VmAction
from ._part156 import VmActionResponse, VmAiInfo, VmFilesInfo, VmLifecycleIntent
from ._part157 import VmLifecycleSelection, VmLifecycleState, VmMcpDefinitionPin
from ._part158 import VmMcpRefreshResponse, VmMcpServer, VmMcpServerKind, VmMcpServersResponse
from ._part159 import VmMcpTool, VmMcpToolsResponse, VmNetworkInfo, VmReadinessResponse
from ._part160 import VmSkillDetailResponse, VmSkillListResponse, VmStartRequest
from ._part161 import VmStatsDetailResponse, VmStatsSummaryResponse, VmStatusResponse, VmSummary
from ._part162 import Widget

__all__ = [
    'AgentAccessListResponse', 'AgentAccessScope', 'AgentAccessSummary', 'AgentOperation', 'AgentSessionScope',
    'ArchivedEventBody', 'AssetFileState', 'AssetFileStatus', 'AssetManifestStatus', 'AssetStatus', 'AuditEvent',
    'AuditHistoryDetails', 'AuthorizationTransaction', 'AuthorizeGoogleRequest', 'AuthorizeGoogleResponse', 'BodyEncoding',
    'BrowserAcknowledgeRequest', 'BrowserAcknowledgeResponse', 'BrowserRequest', 'CapabilitySummary', 'CaptureStatus',
    'CapturedContent', 'CapturedPayload', 'CatalogAvailability', 'CatalogCompatibility', 'CatalogEntryMetadata',
    'CatalogEntryStatus', 'CatalogInfo', 'CatalogKind', 'CatalogRefreshError', 'CatalogRuleKind', 'CatalogRuleParameter',
    'CatalogRuleParameterBoolean', 'CatalogRuleParameterChoice', 'CatalogRuleParameterInteger', 'CatalogRuleParameterText',
    'CatalogSnapshot', 'CatalogSourceOrigin', 'CatalogStatus', 'ConnectionListResponse', 'ConnectionProvider',
    'ConnectionState', 'ConnectionSummary', 'ContainerSpec', 'ContainerState', 'ContainerStatusResponse', 'ContainerSurface',
    'ContainerSurfaceKind', 'CostCoverage', 'CreateAgentAccessRequest', 'CreateAgentAccessResponse', 'CreateNetworkRequest',
    'CreateProxyRequest', 'CreateProxyResponse', 'CreateSessionGrantRequest', 'CredentialAccessRequest',
    'CredentialAccessResponse', 'CredentialAccessResponseGranted', 'CredentialAccessResponseReview',
    'CredentialBindingMetadata', 'CredentialBindingResponse', 'CredentialErrorCode', 'CredentialEvent', 'CredentialEventType',
    'CredentialHttpBinding', 'CredentialInjectRequest', 'CredentialInjectResponse', 'CredentialInventoryResponse',
    'CredentialLoginRequest', 'CredentialLoginStarted', 'CredentialLoginStatus', 'CredentialLoginStatusFailed',
    'CredentialLoginStatusPending', 'CredentialLoginStatusRegistered', 'CredentialOutcome', 'CredentialRotateRequest',
    'CredentialStorage', 'DetectionLevel', 'DisconnectResponse', 'DnsEvent', 'EnrollmentKind', 'EnvironmentAccessRule',
    'EnvironmentApplyIntent', 'EnvironmentApplyPreviewRequest', 'EnvironmentApplyPreviewResponse', 'EnvironmentApplyRequest',
    'EnvironmentApplyResponse', 'EnvironmentApplyTarget', 'EnvironmentApplyTargetPreview', 'EnvironmentArchiveAction',
    'EnvironmentArchiveRequest', 'EnvironmentCapabilityDecision', 'EnvironmentCatalogExpectation', 'EnvironmentCatalogPin',
    'EnvironmentCatalogSelections_EnvironmentCatalogPin', 'EnvironmentCatalogSelections_EnvironmentCatalogPinSelectedItem',
    'EnvironmentCatalogSelections_EnvironmentCatalogSelection',
    'EnvironmentCatalogSelections_EnvironmentCatalogSelectionSelectedItem', 'EnvironmentChangeIntent',
    'EnvironmentChangeRequest', 'EnvironmentCreateRequest', 'EnvironmentCurrentResponse', 'EnvironmentDetectionRule',
    'EnvironmentDocument', 'EnvironmentEffectiveAccessRule', 'EnvironmentEffectiveDetectionRule', 'EnvironmentIdentity',
    'EnvironmentImage', 'EnvironmentImageUpdateAction', 'EnvironmentImageUpdateConstraint', 'EnvironmentImageUpdatePolicy',
    'EnvironmentImageUpdateRequest', 'EnvironmentListItem', 'EnvironmentListResponse', 'EnvironmentListSummary',
    'EnvironmentMcpDefinition', 'EnvironmentMcpDefinitionRemote', 'EnvironmentMcpDefinitionSandbox',
    'EnvironmentMcpPermissions', 'EnvironmentMcps_EnvironmentCatalogPin_EnvironmentMcpDefinition',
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
    'EnvironmentSecretSandbox', 'EnvironmentSkillAvailability', 'EnvironmentSkillDetailResponse',
    'EnvironmentSkillListResponse', 'EnvironmentSkillSummary',
    'EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInput',
    'EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputImage',
    'EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputRepositoriesItem',
    'EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinition',
    'EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionImage',
    'EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionRepositoriesItem',
    'EnvironmentStartup', 'EnvironmentTomlValidationRequest', 'EnvironmentTomlValidationResponse', 'ErrorCode', 'ErrorEvent',
    'ErrorResponse', 'EventBodiesResponse', 'EventBody', 'ExecHistoryDetails', 'ExecOutput', 'ExecOutputEncoding',
    'ExecRequest', 'ExecResponse', 'ExecSource', 'ExecTarget', 'ExposureAccess', 'ExposureInfo', 'ExposureListResponse',
    'ExposureRequest', 'ExposureTarget', 'FileActionCount', 'FileEntryType', 'FileEvent', 'FileEventAction', 'FileListEntry',
    'FileListResponse', 'ForkRequest', 'ForkResponse', 'GrantState', 'HistoryDetails', 'HistoryEntry', 'HistoryLayer',
    'HistoryLayerFilter', 'HistoryResponse', 'HostLogSource', 'HostLogsResponse', 'HostTriageResponse',
    'HttpCredentialPlacement', 'HttpCredentialPlacementHeader', 'HttpCredentialPlacementQuery', 'HttpEvent', 'HypervisorInfo',
    'ImageApp', 'ImageCacheState', 'ImageDownloadPhase', 'ImageDownloadProgress', 'ImageEvidence', 'ImageEvidenceKind',
    'ImageInfo', 'ImageInterface', 'ImageInventoryResponse', 'ImageListResponse', 'ImagePackage', 'ImagePackageInventory',
    'ImagePullRequest', 'ImagePullResponse', 'ImageSurface', 'ImageTool', 'Interaction', 'InteractionBlock',
    'InteractionBlockKind', 'InteractionBody', 'InteractionContent', 'InteractionMessage', 'InteractionMessageKind',
    'InteractionReport', 'InteractionRequest', 'InteractionRequestKind', 'InteractionRole', 'InteractionToolCall',
    'InteractionToolCallKind', 'InteractionToolResult', 'InteractionToolResultKind', 'JsonContent', 'JsonContentKind',
    'ListResponse', 'LocalCredentialAuthority', 'LogsResponse', 'ManagedSessionClaimRequest', 'ManagedSessionClaimResponse',
    'ManagedSessionCloseRequest', 'ManagedSessionCloseResponse', 'ManagedSessionClosedState', 'ManagedSessionCreate',
    'ManagedSessionErrorCode', 'ManagedSessionFailure', 'ManagedSessionOutcome', 'ManagedSessionOwnership',
    'ManagedSessionState', 'MaterialClass', 'McpCatalogDefinition', 'McpCatalogDefinitionRemote', 'McpCatalogDefinitionSandbox',
    'McpCatalogDetailResponse', 'McpCatalogKind', 'McpCatalogListResponse', 'McpCatalogRequirement', 'McpCatalogSummary',
    'McpPublishedTool', 'McpUsage', 'ModelEvent', 'ModelUsage', 'NetworkDecision', 'NetworkInfo', 'NetworkListResponse',
    'NetworkLogEvent', 'NetworkLogsResponse', 'NetworkMemberInfo', 'NetworkMemberState', 'NetworkProtocol', 'PanicEvent',
    'PanicsResponse', 'PersistRequest', 'PersistResponse', 'PiiFilterConfiguration',
    'PluginConfiguration_CredentialBrokerOptions', 'PluginConfiguration_CredentialBrokerOptionsOptions',
    'PluginConfiguration_DummyPostAllowOptions', 'PluginConfiguration_DummyPostAllowOptionsMode',
    'PluginConfiguration_DummyPostAllowOptionsOptions', 'PluginConfiguration_DummyPreEicarOptions',
    'PluginConfiguration_DummyPreEicarOptionsMode', 'PluginConfiguration_DummyPreEicarOptionsOptions',
    'PluginConfiguration_LogSanitizerOptions', 'PluginConfiguration_LogSanitizerOptionsOptions',
    'PluginConfiguration_PiiFilterOptions', 'PluginConfiguration_PiiFilterOptionsMode',
    'PluginConfiguration_PiiFilterOptionsOptions', 'PluginConfiguration_SecretExfiltrationOptions',
    'PluginConfiguration_SecretExfiltrationOptionsMode', 'PluginConfiguration_SecretExfiltrationOptionsOptions',
    'PluginConfiguration_Utf8GuardOptions', 'PluginConfiguration_Utf8GuardOptionsMode',
    'PluginConfiguration_Utf8GuardOptionsOptions', 'PluginControlGroup', 'PluginDetailCapability', 'PluginDirection',
    'PluginEventFamily', 'PluginId', 'PluginStage', 'PreviewSessionResponse', 'PreviewSessionsRevokedResponse', 'ProcessEvent',
    'ProviderRevocationState', 'ProvisionRequest', 'ProvisionResponse', 'ProxyHeartbeatResponse', 'ProxyLeaseRequest',
    'PurgeRequest', 'PurgeResponse', 'RawContent', 'RawContentKind', 'RawContentReason', 'RegistryAccess',
    'RequestApplicationComposition', 'RequestApplicationState', 'RequestDecision', 'RequestDecisionDetails',
    'RequestDetailResponse', 'RequestKind', 'RequestListResponse', 'RequestResolveRequest', 'RequestReviewAvailability',
    'RequestState', 'RequestSummary', 'RequestTargetApplication', 'ResourceSummary', 'RestartAuthentication', 'RestartResponse',
    'RestartStatus', 'RevokeSessionGrantResponse', 'RevokedCredentialAuthority', 'RuleCatalogDefinition',
    'RuleCatalogDefinitionAccess', 'RuleCatalogDefinitionDetection', 'RuleCatalogDetailResponse', 'RuleCatalogListResponse',
    'RuleCatalogSummary', 'RunRequest', 'SandboxEnvironment', 'SandboxInfo', 'ScopeProfileSummary', 'SecurityAskDecision',
    'SecurityAskListResponse', 'SecurityAskRequest', 'SecurityAskResolveRequest', 'SecurityAskStatus', 'SecurityPluginMode',
    'SecurityRuleAction', 'ServiceAvailability', 'ServiceManager', 'SessionDbStatus', 'SessionGrantListResponse',
    'SessionGrantSummary', 'SkillCatalogDetailResponse', 'SkillCatalogListResponse', 'SlowOpEvent', 'StopProxyResponse',
    'StopResponse', 'StorageDiagnostics', 'StreamControl', 'StreamControlCloseStdin', 'StreamControlFocus',
    'StreamControlResize', 'StreamControlStart', 'StreamKind', 'StreamStatus', 'StreamStatusError', 'StreamStatusExit',
    'StreamStatusStarted', 'StreamStatusTerminal', 'SupplyChainChannelEvidence', 'SupplyChainEvidence',
    'SupplyChainManifestEvidence', 'SupplyChainReference', 'TerminalCursor', 'TerminalEvent', 'TerminalEventKind',
    'TerminalModes', 'TerminalNotification', 'TerminalState', 'TerminalSummary', 'TextContent', 'TextContentKind',
    'TimelineEvent', 'TimelineLayer', 'TimelineReference', 'TimelineResponse', 'TimelineStatus', 'ToolDecision', 'ToolEvent',
    'ToolOrigin', 'TransactionState', 'TriageResponse', 'UpdateActionResponse', 'UpdateActionStatus', 'UpdateApplyRequest',
    'UpdateCheckRequest', 'UpdateCommandPlan', 'UpdateCompatibilityState', 'UpdateStatusResponse', 'UpdateTrackState',
    'UpdateTrackStatus', 'UploadResponse', 'ValidationStatus', 'Value', 'VmAction', 'VmActionResponse', 'VmAiInfo',
    'VmFilesInfo', 'VmLifecycleIntent', 'VmLifecycleSelection', 'VmLifecycleState', 'VmMcpDefinitionPin',
    'VmMcpRefreshResponse', 'VmMcpServer', 'VmMcpServerKind', 'VmMcpServersResponse', 'VmMcpTool', 'VmMcpToolsResponse',
    'VmNetworkInfo', 'VmReadinessResponse', 'VmSkillDetailResponse', 'VmSkillListResponse', 'VmStartRequest',
    'VmStatsDetailResponse', 'VmStatsSummaryResponse', 'VmStatusResponse', 'VmSummary', 'Widget',
]
