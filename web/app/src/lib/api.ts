// Gateway API client. Token is module-scoped -- never in localStorage, DOM, logs, or URLs.

import * as gateway from '@capsem/sdk/operations';
import { Connections, CredentialGrants, Environments, HostLogSource, Mcps, NetworkError, Rules, ServiceAvailability, Skills, creationDeadlineMs } from '@capsem/sdk';
import type { CatalogListOptions, CatalogSnapshot, EnvironmentListOptions, EnvironmentRevisionListOptions, EnvironmentRevisionReference, McpCatalogListResponse, RuleCatalogListResponse, SkillCatalogListResponse } from '@capsem/sdk';
import type { AuthorizeGoogleRequest, CreateSessionGrantRequest } from '@capsem/sdk';
import type { StopResponse, VmActionResponse, LogsResponse, VmStatsDetailResponse, EventBodiesResponse } from '@capsem/sdk';
import type { ContainerStatusResponse, ImageListResponse, ImagePullResponse, CredentialInjectProvider, CredentialInjectResponse, CredentialStorage } from '@capsem/sdk';
import { browserUrl } from './models/browser';
import { gatewayBaseUrl } from './gateway-url';
import { surfaceLaunchUrl, type SurfaceSession } from './models/surface';
import { needsGatewayConnection, readGatewayConnection, readGatewayToken } from './gateway-token';
import type { AssetStatus, UpdateApplyRequest } from '@capsem/sdk';
export type { LogsResponse as RawLogsResponse, VmStatsDetailResponse } from '@capsem/sdk';
import { ApiError, GatewaySdk, isAuthRefreshStatus } from './gateway-sdk';
import type {
  StatusResponse,
  SandboxInfo,
  HealthResponse,
  ProvisionRequest,
  ProvisionResponse,
  ExecResponse,
  ForkRequest,
  ForkResponse,
  StatsResponse,
  VmStatsSummary,
  UpdateStatusResponse,
  UpdateActionResponse,
  UpdateCheckRequest,
} from './types/gateway';
import type {
  SettingsResponse,
} from './types/settings';
import type {
  McpDefaultPermission,
  McpServerInfo,
  McpToolInfo,
  ToolPermission,
  FileListResponse,
  FileContentResult,
  FileUploadResponse,
} from './types';

// -- Module state (never exported directly) --

let _token: string | null = null;
let _connected = false;

let _baseUrl = gatewayBaseUrl();
const _sdk = new GatewaySdk({ url: () => _baseUrl, token: () => _token, refreshToken: _refreshToken });

export function listSecurityAsks(vmId:string) {
  return _sdk.call(transport=>gateway.listSecurityAsks(transport,{id:vmId,limit:100}));
}

export function resolveSecurityAsk(vmId:string,askId:string,generation:string,decision:import('@capsem/sdk').SecurityAskDecision) {
  return _sdk.call(transport=>gateway.resolveSecurityAsk(transport,{id:vmId,ask_id:askId,body:{generation,decision}}),false);
}

export async function listEnvironmentRequests() {
  return (await _sdk.call(transport => gateway.listRequests(transport, { pending_only: true }))).requests;
}

export function getEnvironmentRequest(id: string) {
  return _sdk.call(transport => gateway.getRequestInfo(transport, { id }));
}

export function resolveEnvironmentRequest(id: string, body: import('@capsem/sdk').RequestResolveRequest) {
  return _sdk.call(transport => gateway.resolveRequest(transport, { id, body }), false);
}

export function listSavedEnvironments(options: EnvironmentListOptions) {
  return _sdk.call(transport => new Environments(transport).list(options));
}

export function getSavedEnvironment(id: string, signal: AbortSignal) {
  return _sdk.call(transport => new Environments(transport).info(id, { signal }));
}

export function listEnvironmentPlugins(reference: EnvironmentRevisionReference | null, signal: AbortSignal) {
  return _sdk.call(transport => new Environments(transport).plugins(reference, { signal }));
}

export function listEnvironmentRules(reference: EnvironmentRevisionReference, signal: AbortSignal) {
  return _sdk.call(transport => new Environments(transport).rules(reference, { signal }));
}

export async function listSandboxMcpServers(id: string, signal: AbortSignal) {
  const result = await _sdk.call(transport => gateway.listVmMcps(transport, { id }, { signal }));
  if (result.vm_id !== id) throw new Error('Sandbox MCP inventory identity changed.');
  return result;
}

export async function listSandboxMcpTools(id: string, server: string, signal: AbortSignal) {
  const result = await _sdk.call(transport => gateway.listVmMcpTools(transport, { id, server_id: server }, { signal }));
  if (result.vm_id !== id || result.server_id !== server) throw new Error('Sandbox MCP inventory identity changed.');
  return result;
}

export function listEnvironmentCatalog(kind: 'skills' | 'rules' | 'mcp', options: CatalogListOptions) {
  return _sdk.call<SkillCatalogListResponse | RuleCatalogListResponse | McpCatalogListResponse>(transport => {
    if (kind === 'skills') return new Skills(transport).list(options);
    if (kind === 'rules') return new Rules(transport).list(options);
    return new Mcps(transport).list(options);
  });
}

export function getPublishedSkill(id: string, version: string, catalog: CatalogSnapshot, signal: AbortSignal) {
  return _sdk.call(transport => new Skills(transport).get(id, version, catalog, { signal }));
}

export function getPublishedRule(id: string, version: string, catalog: CatalogSnapshot, signal: AbortSignal) {
  return _sdk.call(transport => new Rules(transport).get(id, version, catalog, { signal }));
}

export function getPublishedMcp(id: string, version: string, catalog: CatalogSnapshot, signal: AbortSignal) {
  return _sdk.call(transport => new Mcps(transport).get(id, version, catalog, { signal }));
}

export async function environmentCatalogStatus(signal: AbortSignal) {
  const status = await _sdk.call(transport => gateway.getHypervisorInfo(transport, { signal }));
  return status.catalogs ?? [];
}

export function listSavedEnvironmentRevisions(id: string, options: EnvironmentRevisionListOptions) {
  return _sdk.call(transport => new Environments(transport).listRevisions(id, options));
}

export function getSavedEnvironmentRevision(reference: EnvironmentRevisionReference, signal: AbortSignal) {
  return _sdk.call(transport => new Environments(transport).revision(reference, { signal }));
}

export function validateSavedEnvironmentToml(reference: EnvironmentRevisionReference, toml: string, signal: AbortSignal) {
  return _sdk.call(transport => new Environments(transport).validateToml(reference, toml, { signal }));
}

export function saveEnvironment(body: import('@capsem/sdk').EnvironmentCreateRequest,
  base: import('@capsem/sdk').EnvironmentRevisionReference | null) {
  return _sdk.call(transport => {
    const environments = new Environments(transport);
    return base ? environments.change(base.environment_id, { ...body, base_revision_id: base.revision_id }) : environments.create(body);
  }, false);
}

export function archiveEnvironment(id: string, request: import('@capsem/sdk').EnvironmentArchiveRequest) {
  return _sdk.call(transport => new Environments(transport).change(id, request), false);
}

export function checkSavedEnvironmentImageUpdate(reference: EnvironmentRevisionReference, signal: AbortSignal) {
  return _sdk.call(transport => new Environments(transport).checkImageUpdate(reference, { signal }));
}

export function approveEnvironmentImageUpdate(id: string, request: import('@capsem/sdk').EnvironmentImageUpdateRequest) {
  return _sdk.call(transport => new Environments(transport).change(id, request), false);
}

export function promoteEnvironment(id: string, request: import('@capsem/sdk').EnvironmentPromotionRequest) {
  return _sdk.call(transport => new Environments(transport).promote(id, request), false);
}

export function applySavedEnvironment(id: string, request: import('@capsem/sdk').EnvironmentApplyRequest) {
  return _sdk.call(transport => new Environments(transport).apply(id, request), false);
}

export function previewSavedEnvironmentApplication(id: string, request: import('@capsem/sdk').EnvironmentApplyPreviewRequest, signal: AbortSignal) {
  return _sdk.call(transport => new Environments(transport).previewApplication(id, request, { signal }));
}

// -- Public getters --

export function isConnected(): boolean {
  return _connected;
}

export function getBaseUrl(): string {
  return _baseUrl;
}

export type InitResult = {
  connected: boolean;
  reachable: boolean;
  version: string | null;
  reason: 'ok' | 'offline' | 'auth' | 'service_unavailable';
};

export type PluginMode = 'allow' | 'ask' | 'block' | 'disable' | 'rewrite';
export type PluginDetectionLevel = 'informational' | 'low' | 'medium' | 'high' | 'critical';
export type PluginStage = 'preprocess' | 'postprocess' | 'logging';
export type PluginDetailRouteKind = 'credential_broker';

export interface ContentFilterConfig {
  direction:'inbound'|'outbound'|'both';
  email:boolean;
  phone:boolean;
  card:boolean;
  ssn:boolean;
}

export interface PluginConfig {
  mode: PluginMode;
  detection_level: PluginDetectionLevel;
  content?:ContentFilterConfig;
}

export interface BrokeredCredentialStatus {
  source?: string | null;
  provider: string | null;
  credential_ref: string;
  observed_count: number;
  injected_count: number;
  replay_available: boolean;
  last_seen: string | null;
}

export interface PluginRuntimeStatus {
  enabled: boolean;
  event_count: number;
  execution_count: number;
  applied_count: number;
  skipped_count: number;
  total_duration_us: number;
  max_duration_us: number;
  detection_count: number;
  block_count: number;
  rewrite_count: number;
  last_error: string | null;
  brokered_credentials: BrokeredCredentialStatus[];
}

export interface PluginCapabilities {
  event_families: string[];
  credential_providers: string[];
  credential_sources: string[];
}

export interface PluginDetailRoute {
  id: string;
  label: string;
  kind: PluginDetailRouteKind;
  path: string;
}

export interface PluginInfo {
  id: string;
  name: string;
  config: PluginConfig;
  default_config: PluginConfig;
  overridden: boolean;
  description: string;
  stage: PluginStage;
  version: string;
  capabilities: PluginCapabilities;
  runtime: PluginRuntimeStatus;
  detail_routes: PluginDetailRoute[];
}

export interface PluginListResponse {
  plugins: PluginInfo[];
}

export type CredentialBrokerForkGrantDefault = 'inherit';

export interface CredentialBrokerVmGrant {
  vm_id: string;
  enabled: boolean;
}

export interface CredentialBrokerGrantStatus {
  enabled: boolean;
  vm_grants: CredentialBrokerVmGrant[];
  fork_default: CredentialBrokerForkGrantDefault;
}

export interface CredentialBrokerCorpConstraint {
  id: string;
  description: string;
}

export interface CredentialStoreStatus {
  backend: string;
  ready: boolean;
  status: 'ready' | 'degraded';
  cached_count: number;
  last_hydrated_count: number;
  last_hydrated_unix_ms: number | null;
  last_error: string | null;
}

export interface CredentialBrokerInfo {
  sessions?: { vm_id: string; inventory: BrokeredCredentialStatus[] }[];
  plugin_id: 'credential_broker';
  store: CredentialStoreStatus;
  inventory: BrokeredCredentialStatus[];
  grants: CredentialBrokerGrantStatus;
  corp_constraints: CredentialBrokerCorpConstraint[];
}

export type SecurityRuleAction = 'allow' | 'ask' | 'block' | 'preprocess' | 'rewrite' | 'postprocess';
export type SecurityRuleDetectionLevel = 'informational' | 'low' | 'medium' | 'high' | 'critical';
export type RuntimeSecurityRuleDetectionLevel = SecurityRuleDetectionLevel | 'none';

export interface SecurityRuleActionCount {
  rule_action: SecurityRuleAction;
  count: number;
}

export interface SecurityRuleEventTypeCount {
  event_type: string;
  count: number;
}

export interface SecurityRuleDetectionLevelCount {
  detection_level: RuntimeSecurityRuleDetectionLevel;
  count: number;
}

export interface SecurityRuleStatsByRule {
  rule_id: string;
  rule_action: SecurityRuleAction;
  detection_level: RuntimeSecurityRuleDetectionLevel;
  count: number;
  latest_event_id: string;
  latest_timestamp_unix_ms: number;
}

export interface SecurityRuleStats {
  total: number;
  by_action: SecurityRuleActionCount[];
  by_event_type: SecurityRuleEventTypeCount[];
  by_level: SecurityRuleDetectionLevelCount[];
  by_rule: SecurityRuleStatsByRule[];
}

export interface SecurityRuleEvent {
  timestamp_unix_ms: number;
  event_id: string;
  event_type: string;
  rule_id: string;
  rule_action: SecurityRuleAction;
  detection_level: RuntimeSecurityRuleDetectionLevel;
  rule_json: string;
  event_json: string;
  trace_id?: string | null;
}

// -- Initialization --

export async function init(): Promise<InitResult> {
  console.log('[api] init() baseUrl=%s', _baseUrl);
  try {
    const connection = needsGatewayConnection() ? await readGatewayConnection(_baseUrl) : null;
    if (needsGatewayConnection() && !connection) {
      _connected = false;
      _token = null;
      return { connected: false, reachable: false, version: null, reason: 'offline' };
    }
    if (connection && connection.gatewayUrl !== _baseUrl) {
      _baseUrl = connection.gatewayUrl;
      _applyToken(connection.token, true);
    }
    // Probe health first (unauthenticated)
    const healthResp = await fetch(`${_baseUrl}/health`);
    if (!healthResp.ok) {
      _connected = false;
      
      return { connected: false, reachable: false, version: null, reason: 'offline' };
    }
    const health: HealthResponse = await healthResp.json();

    const token = connection?.token ?? await readGatewayToken(_baseUrl);
    if (!token) {
      _connected = false;
      
      return { connected: false, reachable: true, version: health.version, reason: 'auth' };
    }
    _applyToken(token);

    const serviceRunning = await _serviceStatusRunning();
    if (!serviceRunning) {
      _connected = false;
      console.log('[api] init: gateway reachable but service status is unavailable');
      return { connected: false, reachable: true, version: health.version, reason: 'service_unavailable' };
    }

    _connected = true;
    console.log('[api] init OK: connected, token acquired, service running, version=%s', health.version);
    _connectEventWs();
    return { connected: true, reachable: true, version: health.version, reason: 'ok' };
  } catch {
    _connected = false;
    _token = null;
    
    return { connected: false, reachable: false, version: null, reason: 'offline' };
  }
}

async function _serviceStatusRunning(): Promise<boolean> {
  if (!_token) return false;
  try {
    const status = await _sdk.call(gateway.getHypervisorInfo);
    return status.service === ServiceAvailability.RUNNING;
  } catch (error) {
    if (error instanceof NetworkError || error instanceof ApiError) return false;
    throw error;
  }
}

function _applyToken(token: string, destinationChanged = false): void {
  if (_token === token && !destinationChanged) return;
  _token = token;
  if (_eventWs) {
    const ws = _eventWs;
    _eventWs = null;
    ws.onclose = null;
    ws.close();
  }
}

async function _refreshToken(): Promise<boolean> {
  try {
    const token = await readGatewayToken(_baseUrl);
    if (!token) {
      _connected = false;
      _token = null;
      return false;
    }
    _applyToken(token);
    _connected = true;
    _connectEventWs();
    return true;
  } catch {
    _connected = false;
    _token = null;
    return false;
  }
}

export async function healthCheck(): Promise<boolean> {
  try {
    const resp = await fetch(`${_baseUrl}/health`);
    if (!resp.ok) {
      _connected = false;
      return false;
    }
  } catch {
    _connected = false;
    return false;
  }
  const serviceRunning = await _serviceStatusRunning();
  _connected = serviceRunning;
  return serviceRunning;
}

// -- HTTP helpers (private) --

async function _request(method: string, path: string, body?: unknown, retryAuth = true, signal?: AbortSignal): Promise<Response> {
  const init: RequestInit = {
    headers: {
      Authorization: `Bearer ${_token}`,
      ...(body !== undefined ? { 'Content-Type': 'application/json' } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  };
  if (method !== 'GET') {
    init.method = method;
  }
  const resp = await fetch(`${_baseUrl}${path}`, {
    ...init,
    ...(signal ? { signal } : {}),
  });
  if (!resp.ok && retryAuth && isAuthRefreshStatus(resp.status) && await _refreshToken()) {
    return _request(method, path, body, false, signal);
  }
  if (!resp.ok) {
    const body = await resp.text();
    throw new ApiError(resp.status, body);
  }
  return resp;
}

async function _get(path: string): Promise<Response> {
  return _request('GET', path);
}

async function _post(path: string, body?: unknown): Promise<Response> {
  return _request('POST', path, body);
}

async function _patch(path: string, body?: unknown): Promise<Response> {
  return _request('PATCH', path, body);
}

// Helper: returns true if error is a network failure (gateway unreachable)
function isNetworkError(err: unknown): boolean {
  return !(err instanceof ApiError);
}

// -- Status --

export async function getStatus(): Promise<StatusResponse> {
  if (!_connected) {
    console.log('[api] getStatus() skipped: not connected');
    return emptyStatus();
  }
  try {
    return await _sdk.call(gateway.getHypervisorInfo);
  } catch (err) {
    if (err instanceof NetworkError) {
      _connected = false;
      return emptyStatus();
    }
    throw err;
  }
}

export async function getVmInfo(id: string): Promise<SandboxInfo> {
  if (!_connected) throw new Error('Gateway not connected');
  return _sdk.call(transport => gateway.getVmInfo(transport, { id }));
}

async function routeJson(path: string): Promise<unknown> {
  const resp = await _get(path);
  return await resp.json();
}

function settledValue(result: PromiseSettledResult<unknown>): unknown {
  if (result.status === 'fulfilled') return result.value;
  return { error: result.reason instanceof Error ? result.reason.message : String(result.reason) };
}

export async function debugSnapshot(): Promise<unknown> {
  const [status, assetsStatus, corpInfo, updateStatus] = await Promise.allSettled([
    getStatus(),
    getAssetsStatus(),
    routeJson('/corp/info'),
    getUpdateStatus(),
  ]);
  return {
    generated_at: new Date().toISOString(),
    connected: _connected,
    base_url: _baseUrl,
    status: settledValue(status),
    assets_status: settledValue(assetsStatus),
    corp_info: settledValue(corpInfo),
    update_status: settledValue(updateStatus),
  };
}

/** Canonical installed-system status used by the About page. The fields are
 * sourced from the same service endpoints as `capsem status`; this is not a
 * settings snapshot and it fails if any required status source is unavailable. */
export interface CapsemStatus {
  version: string;
  service: string;
  manifest: Record<string, unknown>;
  manifest_metadata: Record<string, unknown>;
  assets: AssetStatus;
  corp: Record<string, unknown>;
  updates: UpdateStatusResponse;
}

export async function getCapsemStatus(): Promise<CapsemStatus> {
  const resp = await _get('/system/status');
  return await resp.json();
}

function emptyStatus(): StatusResponse {
  return {
    service: 'offline',
    gateway_version: '',
    vm_count: 0,
    vms: [],
    resource_summary: {
      total_ram_mb: 0,
      total_cpus: 0,
      running_count: 0,
      stopped_count: 0,
      suspended_count: 0,
    },
  };
}

// -- VM lifecycle --

export async function provisionVm(opts: ProvisionRequest): Promise<ProvisionResponse> {
  if (opts.environment) {
    return _sdk.call(async transport => {
      const timeoutMs = await creationDeadlineMs(transport, opts);
      return gateway.createVm(transport, { body: opts }, { timeoutMs });
    }, false);
  }
  return _sdk.call(transport => gateway.createVm(transport, { body: opts }));
}

export async function stopVm(id: string): Promise<StopResponse> {
  return _sdk.call(transport => gateway.stopVm(transport, { id }));
}

export async function suspendVm(id: string): Promise<VmActionResponse> {
  return _sdk.call(transport => gateway.pauseVm(transport, { id }));
}

export async function deleteVm(id: string): Promise<VmActionResponse> {
  return _sdk.call(transport => gateway.deleteVm(transport, { id }));
}

export async function purge(): Promise<Record<string, unknown>> {
  const resp = await _post('/purge', {});
  return await resp.json();
}

export async function resumeVm(id: string): Promise<ProvisionResponse> {
  return _sdk.call(transport => gateway.resumeVm(transport, { id }));
}

export async function startVm(id: string): Promise<ProvisionResponse> {
  return _sdk.call(transport => gateway.startVm(transport, { id }));
}

export async function forkVm(id: string, opts: ForkRequest): Promise<ForkResponse> {
  return _sdk.call(transport => gateway.forkVm(transport, { id, body: opts }));
}

// -- VM inspection --

export async function getVmLogs(id: string): Promise<LogsResponse> {
  if (!_connected) return { logs: '', serial_logs: null, process_logs: null };
  try {
    return await _sdk.call(transport => gateway.getVmLogs(transport, { id }));
  } catch (err) {
    if (err instanceof NetworkError) {
      _connected = false;
      return { logs: '', serial_logs: null, process_logs: null };
    }
    throw err;
  }
}

export async function getServiceLogs(): Promise<string> {
  if (!_connected) return '';
  try {
    const result = await _sdk.call(transport => gateway.getHypervisorLogs(transport, { name: HostLogSource.SERVICE }));
    return result.text;
  } catch (err) {
    if (err instanceof NetworkError) {
      _connected = false;
      return '';
    }
    throw err;
  }
}

export async function execCommand(
  id: string,
  command: string,
  timeoutSecs?: number,
): Promise<ExecResponse> {
  return _sdk.call(transport => gateway.execVm(transport, {
    id, body: { command, ...(timeoutSecs === undefined ? {} : { timeout_secs: timeoutSecs }) },
  }));
}

const EMPTY_VM_STATS_SUMMARY: VmStatsSummary = {
  total_requests: 0,
  allowed_requests: 0,
  denied_requests: 0,
  total_input_tokens: 0,
  total_thinking_tokens: 0,
  total_output_tokens: 0,
  total_tool_calls: 0,
  total_estimated_cost: 0,
};

export async function getVmStatsSummary(id: string): Promise<VmStatsSummary> {
  if (!_connected) return EMPTY_VM_STATS_SUMMARY;
  try {
    return await _sdk.call(transport => gateway.getVmStatsSummary(transport, { id }));
  } catch (err) {
    if (err instanceof NetworkError) {
      _connected = false;
      return EMPTY_VM_STATS_SUMMARY;
    }
    throw err;
  }
}

/** A session's container workload, or null when it runs none. */
export async function getContainerStatus(id: string): Promise<ContainerStatusResponse | null> {
  if (!_connected) return null;
  try {
    return await _sdk.call(transport => gateway.getVmContainer(transport, { id }));
  } catch (err) {
    if (err instanceof ApiError && err.status === 404) return null;
    if (err instanceof NetworkError) {
      _connected = false;
      return null;
    }
    throw err;
  }
}

/** Open a session's app surface in the browser, through the gateway. */
export async function openSurface(id: string): Promise<void> {
  const session = await createSurfaceSession(id);
  await openUrl(surfaceLaunchUrl(_baseUrl, id, session));
}

/** Mint only a scoped preview; the workload's exposure may still be starting. */
export async function createSurfaceSession(id: string, signal = AbortSignal.timeout(120_000)): Promise<SurfaceSession> {
  const deadline = Date.now() + 120_000;
  for (;;) {
    signal.throwIfAborted();
    try {
      const response = await _request('POST', `/vms/${encodeURIComponent(id)}/surface/session`, undefined, true, signal);
      return await response.json();
    } catch (error) {
      if (!(error instanceof ApiError) || error.status !== 404 || Date.now() >= deadline) throw error;
    }
    await new Promise<void>((resolve, reject) => {
      const abort = () => { clearTimeout(timer); signal.removeEventListener('abort', abort); reject(signal.reason); };
      const timer = setTimeout(() => { signal.removeEventListener('abort', abort); resolve(); }, 500);
      signal.addEventListener('abort', abort, { once: true });
      if (signal.aborted) abort();
    });
  }
}

export async function getVmStatsDetail(id: string): Promise<VmStatsDetailResponse> {
  const empty: VmStatsDetailResponse = {
    model_stats: [],
    model_events: [],
    tool_events: [],
    http_events: [],
    dns_events: [],
    file_events: [],
    process_events: [],
    audit_events: [],
    credential_events: [],
    body_blobs: {},
    interactions: { items: [], bodies: [] },
  };
  if (!_connected) return empty;
  try {
    return await _sdk.call(transport => gateway.getVmStatsDetail(transport, { id }));
  } catch (err) {
    if (err instanceof NetworkError) {
      _connected = false;
      return empty;
    }
    throw err;
  }
}

export async function fetchEventBodies(id: string, eventId: string): Promise<EventBodiesResponse> {
  return _sdk.call(transport => gateway.getVmEventBodies(transport, { id, event_id: eventId }));
}

// -- Images --

export async function getImages(signal?: AbortSignal, refresh = false): Promise<ImageListResponse> {
  return _sdk.call(transport => gateway.listImages(transport, { refresh }, { signal }));
}

/** Catalog-authorized exact-image evidence, fetched only when Info is opened. */
export async function getImageInventory(name:string,image:string,signal:AbortSignal) {
  return _sdk.call(transport=>gateway.getImageInventory(transport,{name,image},{signal,timeoutMs:35_000}));
}

export async function pullImage(image: string): Promise<ImagePullResponse> {
  return _sdk.call(transport => gateway.pullImage(transport, { body: { image } }));
}

// -- Stats --

/** Fetch cross-session stats folded from the host ledger and live sessions. */
export async function getStats(): Promise<StatsResponse> {
  if (!_connected) throw new Error('Usage is unavailable while the service is disconnected.');
  try {
    const resp = await _get('/stats');
    return await resp.json();
  } catch (err) {
    if (isNetworkError(err)) {
      _connected = false;
      throw err;
    }
    throw err;
  }
}

// -- Real-time events (WebSocket /events) --

interface VmStateEvent {
  state: string;
  trigger?: string;
  message?: string;
}

let _eventWs: WebSocket | null = null;
const _vmStateCallbacks: ((payload: VmStateEvent) => void)[] = [];
const _approvalCallbacks = new Set<{ changed: (id: string) => void; connected: () => void }>();
const _environmentRequestCallbacks = new Set<{ changed: (id: string) => void; connected: () => void }>();
const sessionUuid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;

function _connectEventWs() {
  if (_eventWs) return;
  if (!_token) return;
  const wsBase = _baseUrl.replace(/^http/, 'ws');
  const evUrl = `${wsBase}/events?token=${_token}`;
  console.log('[api] events-ws connecting url=%s', evUrl.replace(/token=[^&]+/, 'token=***'));
  const ws = new WebSocket(evUrl);
  _eventWs = ws;
  ws.onopen = () => {
    if (_eventWs !== ws) return;
    console.log('[api] events-ws connected');
    for (const listener of _approvalCallbacks) listener.connected();
    for (const listener of _environmentRequestCallbacks) listener.connected();
  };
  ws.onmessage = (ev) => {
    if (_eventWs !== ws) return;
    try {
      const msg = JSON.parse(ev.data as string);
      if (msg.type === 'vm-state-changed') {
        for (const cb of _vmStateCallbacks) cb(msg.payload);
      } else if (msg.type === 'approval-pending' || msg.type === 'environment-requests-changed') {
        const id: unknown = msg.payload?.id;
        if (typeof id === 'string' && id !== '00000000-0000-0000-0000-000000000000' && sessionUuid.test(id)) {
          const listeners = msg.type === 'approval-pending' ? _approvalCallbacks : _environmentRequestCallbacks;
          for (const listener of listeners) listener.changed(id);
        }
      }
    } catch {
      // Ignore malformed messages.
    }
  };
  ws.onerror = () => {
    console.warn('[api] events-ws error');
  };
  ws.onclose = () => {
    if (_eventWs !== ws) return;
    console.log('[api] events-ws closed, reconnecting in 5s');
    _eventWs = null;
    // Auto-reconnect after 5s if still connected.
    if (_connected) {
      setTimeout(() => { void _refreshToken(); }, 5000);
    }
  };
}

/** Refresh the named queue on an event and reconcile state when the feed opens. */
export function onApprovalQueueChanged(changed: (id: string) => void, connected: () => void): () => void {
  const listener = { changed, connected };
  _approvalCallbacks.add(listener);
  return () => { _approvalCallbacks.delete(listener); };
}

export function onEnvironmentRequestsChanged(changed: (id: string) => void, connected: () => void): () => void {
  const listener = { changed, connected };
  _environmentRequestCallbacks.add(listener);
  return () => { _environmentRequestCallbacks.delete(listener); };
}

/** Subscribe to VM state change events. Returns an unsubscribe function. */
export function onVmStateChanged(cb: (payload: VmStateEvent) => void): () => void {
  _vmStateCallbacks.push(cb);
  return () => {
    const i = _vmStateCallbacks.indexOf(cb);
    if (i >= 0) _vmStateCallbacks.splice(i, 1);
  };
}

// -- Settings --

/** Load the merged settings tree (user + corp + defaults). */
export async function getSettings(signal?: AbortSignal): Promise<SettingsResponse> {
  const resp = await _request('GET', '/settings/info', undefined, true, signal);
  return await resp.json();
}

/** Save settings changes. Returns the updated settings tree. */
export async function saveSettings(changes: Record<string, unknown>): Promise<SettingsResponse> {
  const resp = await _patch('/settings/edit', changes);
  return await resp.json();
}

// -- Runtime ledger --

export async function getSecurityLatest(): Promise<unknown> {
  const resp = await _get('/security/latest');
  return await resp.json();
}

export async function getSecurityStatus(): Promise<unknown> {
  const resp = await _get('/security/status');
  return await resp.json();
}

export async function getVmSecurityLatest(id: string, limit = 100): Promise<SecurityRuleEvent[]> {
  const resp = await _get(`/vms/${encodeURIComponent(id)}/security/latest?limit=${encodeURIComponent(String(limit))}`);
  return await resp.json();
}

export async function getVmSecurityStatus(id: string): Promise<SecurityRuleStats> {
  const resp = await _get(`/vms/${encodeURIComponent(id)}/security/status`);
  return await resp.json();
}

export async function getEnforcementLatest(): Promise<unknown> {
  const resp = await _get('/enforcement/latest');
  return await resp.json();
}

export async function getEnforcementStatus(): Promise<unknown> {
  const resp = await _get('/enforcement/status');
  return await resp.json();
}

export async function getVmEnforcementLatest(id: string, limit = 100): Promise<SecurityRuleEvent[]> {
  const resp = await _get(`/vms/${encodeURIComponent(id)}/enforcement/latest?limit=${encodeURIComponent(String(limit))}`);
  return await resp.json();
}

export async function getVmEnforcementStatus(id: string): Promise<SecurityRuleStats> {
  const resp = await _get(`/vms/${encodeURIComponent(id)}/enforcement/status`);
  return await resp.json();
}

export async function getDetectionLatest(): Promise<unknown> {
  const resp = await _get('/detection/latest');
  return await resp.json();
}

export async function getDetectionStatus(): Promise<unknown> {
  const resp = await _get('/detection/status');
  return await resp.json();
}

export async function getVmDetectionLatest(id: string, limit = 100): Promise<SecurityRuleEvent[]> {
  const resp = await _get(`/vms/${encodeURIComponent(id)}/detection/latest?limit=${encodeURIComponent(String(limit))}`);
  return await resp.json();
}

export async function getVmDetectionStatus(id: string): Promise<SecurityRuleStats> {
  const resp = await _get(`/vms/${encodeURIComponent(id)}/detection/status`);
  return await resp.json();
}

// -- Plugins --

// Consent and session approval are separate explicit actions. Mutations never replay.
export function listConnections() {
  return _sdk.call(transport => new Connections(transport).list());
}

export function authorizeGoogleConnection(request: AuthorizeGoogleRequest) {
  return _sdk.call(transport => new Connections(transport).authorizeGoogle(request), false);
}

export function getConnectionAuthorization(id: string) {
  return _sdk.call(transport => new Connections(transport).authorization(id));
}

export function cancelConnectionAuthorization(id: string) {
  return _sdk.call(transport => new Connections(transport).cancelAuthorization(id), false);
}

export function getConnection(id: string) {
  return _sdk.call(transport => new Connections(transport).get(id));
}

export function disconnectConnection(id: string) {
  return _sdk.call(transport => new Connections(transport).disconnect(id), false);
}

export function listSessionCredentialGrants(id: string) {
  return _sdk.call(transport => new CredentialGrants(async () => ({transport, id})).list());
}

export function createSessionCredentialGrant(id: string, request: CreateSessionGrantRequest) {
  return _sdk.call(transport => new CredentialGrants(async () => ({transport, id})).create(request), false);
}

export function revokeSessionCredentialGrant(id: string, grantId: string) {
  return _sdk.call(transport => new CredentialGrants(async () => ({transport, id})).revoke(grantId), false);
}

/** Explicit host material; never replay this mutation or fabricate offline success. */
export function injectCredential(provider: CredentialInjectProvider, value: string, storage: CredentialStorage): Promise<CredentialInjectResponse> {
  return _sdk.call(transport => gateway.injectCredential(transport, {body: {provider, value, storage}}), false);
}

export async function listPlugins(): Promise<PluginListResponse> {
  const resp = await _get('/plugins/list');
  return await resp.json();
}

/** Edit a plugin's mode or detection level in the user's settings.toml. */
export async function updatePlugin(pluginId: string, update: Partial<PluginConfig>): Promise<PluginInfo> {
  const resp = await _patch(`/plugins/${encodeURIComponent(pluginId)}/edit`, update);
  return await resp.json();
}

export async function getCredentialBrokerInfo(): Promise<CredentialBrokerInfo> {
  const resp = await _get('/plugins/credential_broker/credentials/info');
  return await resp.json();
}

export async function reloadCredentialBrokerStore(): Promise<CredentialBrokerInfo> {
  const resp = await _post('/plugins/credential_broker/credentials/reload', {});
  return await resp.json();
}

// -- MCP --

/** List configured MCP servers with tool counts (runtime). */
export async function getMcpServers(): Promise<McpServerInfo[]> {
  if (!_connected) return [];
  try {
    const resp = await _get('/mcp/servers/list');
    return await resp.json();
  } catch (err) {
    if (isNetworkError(err)) return [];
    throw err;
  }
}

/** Read the default MCP tool permission and where it comes from. */
export async function getMcpDefaultPermission(): Promise<McpDefaultPermission> {
  const resp = await _get('/mcp/default/info');
  return await resp.json();
}

/** List discovered MCP tools with their effective permission. */
export async function getMcpTools(serverId: string): Promise<McpToolInfo[]> {
  if (!_connected) return [];
  try {
    const resp = await _get(`/mcp/servers/${encodeURIComponent(serverId)}/tools/list`);
    return await resp.json();
  } catch (err) {
    if (isNetworkError(err)) return [];
    throw err;
  }
}

/** Re-discover tools from an MCP server. */
export async function refreshMcpTools(serverId: string): Promise<void> {
  await _post(`/mcp/servers/${encodeURIComponent(serverId)}/refresh`);
}

/** Edit the default MCP tool permission in the user's settings.toml. */
export async function updateMcpDefaultPermission(action: ToolPermission): Promise<void> {
  await _patch('/mcp/default/edit', { action });
}

/** Edit one MCP tool's permission in the user's settings.toml. */
export async function updateMcpToolPermission(
  serverId: string,
  toolId: string,
  action: ToolPermission,
): Promise<void> {
  await _patch(
    `/mcp/servers/${encodeURIComponent(serverId)}/tools/${encodeURIComponent(toolId)}/edit`,
    { action },
  );
}

/** Call a built-in MCP file tool. */
export async function callMcpTool(
  serverId: string,
  toolId: string,
  args: Record<string, unknown>,
): Promise<unknown> {
  const resp = await _post(
    `/mcp/servers/${encodeURIComponent(serverId)}/tools/${encodeURIComponent(toolId)}/call`,
    args,
  );
  return await resp.json();
}

// -- Assets --

/** Get VM asset status for this host's architecture. */
export async function getAssetsStatus(): Promise<AssetStatus> {
  return _sdk.call(gateway.getAssetStatus);
}

/** Start downloading missing or invalid VM assets; returns the refreshed status. */
export async function ensureAssets(): Promise<AssetStatus> {
  const resp = await _post('/assets/ensure', {});
  return await resp.json();
}

// -- Release channel / updates --

export async function getUpdateStatus(): Promise<UpdateStatusResponse> {
  return _sdk.call(gateway.getUpdateStatus);
}

export async function checkForUpdates(request: UpdateCheckRequest = {}): Promise<UpdateActionResponse> {
  const resp = await _post('/update/check', request);
  return await resp.json();
}

export async function applyUpdate(
  opts: UpdateApplyRequest = {},
): Promise<UpdateActionResponse> {
  return _sdk.call(transport => gateway.updateHypervisor(transport, { body: opts }));
}

export async function acknowledgeBrowserRequest(vmId: string, body: import('@capsem/sdk').BrowserAcknowledgeRequest): Promise<void> {
  const receipt = await _sdk.call(transport => gateway.acknowledgeBrowserRequest(transport,
    {id:vmId, body}, {timeoutMs:2000}), false);
  if (receipt.vm_id !== vmId || receipt.owner_generation !== body.owner_generation || receipt.request_id !== body.request_id) {
    throw new ApiError(502, 'Browser confirmation did not match the request');
  }
}

// -- App actions --

/** Open a URL in the system default browser. Routes through the Tauri IPC
 * inside the desktop shell (where `window.open` is a no-op) and falls back to
 * a new tab in the browser. */
export async function openUrl(url: string, vmId?: string): Promise<void> {
  const target = browserUrl(url);
  if (!target) throw new Error('Unsupported browser URL');
  if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
    if (vmId && !_token) throw new Error('Browser session unavailable');
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('open_url', { url, browser: vmId ? { gatewayUrl: _baseUrl, token: _token, vmId } : null });
    return;
  }
  const child = window.open('', '_blank');
  if (!child) throw new Error('Browser opening was blocked');
  child.opener = null;
  const referrer = child.document.createElement('meta');
  referrer.name = 'referrer';
  referrer.content = 'no-referrer';
  child.document.head.append(referrer);
  child.location.replace(target);
}

// -- Files API (host-side VirtioFS) --

/** Sanitize a file path: allowlist [a-zA-Z0-9._\-/], strip leading slashes. */
export function sanitizePath(raw: string): string {
  return raw.replace(/[^a-zA-Z0-9._\-/]/g, '').replace(/\/+/g, '/').replace(/^\//, '');
}

/** List files in a VM workspace directory. */
export async function listFiles(id: string, path?: string, depth?: number): Promise<FileListResponse> {
  return _sdk.call(transport => gateway.listVmFiles(transport, {
    id, ...(path ? { path: sanitizePath(path) } : {}), ...(depth == null ? {} : { depth }),
  }));
}

/** Download a file from a VM workspace. Returns text, blob, and size. */
export async function getFileContent(id: string, path: string, mime?: string | null): Promise<FileContentResult> {
  const bytes = await _sdk.call(transport => gateway.downloadVmFile(transport, { id, path: sanitizePath(path) }));
  const blob = new Blob([new Uint8Array(bytes)], { type: mime ?? 'application/octet-stream' });
  const text = new TextDecoder().decode(bytes);
  return { text, blob, size: blob.size };
}

/** Upload a file to a VM workspace. */
export async function uploadFile(id: string, path: string, content: Blob | string): Promise<FileUploadResponse> {
  const body = typeof content === 'string' ? new TextEncoder().encode(content) : new Uint8Array(await content.arrayBuffer());
  return _sdk.call(transport => gateway.uploadVmFile(transport, { id, path: sanitizePath(path), body }));
}
