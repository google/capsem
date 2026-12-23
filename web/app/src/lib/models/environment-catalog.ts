import { CatalogAvailability, CatalogRefreshError, EnvironmentDraftSchema, type CatalogStatus, type EnvironmentCapabilityDecision, type EnvironmentCatalogPin, type EnvironmentMcpDefinition, type EnvironmentMcpDefinitionRemote, type EnvironmentMcpDefinitionSandbox, type EnvironmentMcpPermissions } from '@capsem/sdk';
import type { CatalogRuleParameter, EnvironmentRuleParameter, RuleCatalogDetailResponse } from '@capsem/sdk';
import { environmentSections, sameEnvironmentValue, type EnvironmentDraft, type McpCatalogInput } from './environment-editor';

export type CatalogDraftSection = 'skills' | 'access' | 'detection' | 'mcps';

function readSection(value: string, section: CatalogDraftSection): EnvironmentDraft {
  try {
    const result = EnvironmentDraftSchema.safeParse({ name: 'selection', [section]: JSON.parse(value) });
    if (result.success) return result.data;
  } catch {
    // The editor keeps the original text so the operator can correct it.
  }
  throw new Error(`Check the configuration for ${environmentSections[section]} before staging a catalog entry.`);
}

function selected(draft: EnvironmentDraft, section: CatalogDraftSection) {
  return (section === 'skills' ? draft.skills : draft[section]?.catalog)?.selected ?? [];
}

export function catalogDraftSelections(value: string, section: CatalogDraftSection) {
  try {
    return selected(readSection(value, section), section);
  } catch {
    return [];
  }
}

export function currentCatalogSelection(value: string, section: CatalogDraftSection, id: string) {
  return catalogDraftSelections(value, section).find(item => item.id === id);
}

export function stageSkillCatalogSelection(value: string, pin: EnvironmentCatalogPin): string {
  const { skills } = readSection(value, 'skills');
  const entries = skills?.selected ?? [];
  const previous = entries.find(item => item.id === pin.id);
  if (previous?.version === pin.version && !previous.expected_catalog) return value;
  const selection = catalogSelector(pin);
  const replacement = previous ? entries.map(item => item.id === pin.id ? selection : item) : [...entries, selection];
  return JSON.stringify({ ...skills, selected: replacement }, null, 2);
}

export function catalogSelector(pin: EnvironmentCatalogPin) {
  return { id: pin.id, version: pin.version, expected_catalog: { reference: pin.catalog_reference, digest: pin.resolved_digest } };
}

export function matchesCatalogPin(reference: { reference: string; digest: string }, pin: EnvironmentCatalogPin) {
  return reference.reference === pin.catalog_reference && reference.digest === pin.resolved_digest;
}

export type RuleParameterValues = Record<string, EnvironmentRuleParameter>;

export function currentRuleParameters(value: string, section: 'access' | 'detection', id: string) {
  try {
    const parameters = readSection(value, section)[section]?.parameters;
    return parameters && Object.hasOwn(parameters, id) ? parameters[id] : undefined;
  } catch {
    return undefined;
  }
}

function validRuleParameter(parameter: CatalogRuleParameter, value: EnvironmentRuleParameter) {
  switch (parameter.type) {
    case 'boolean': return typeof value === 'boolean';
    case 'integer': return typeof value === 'number' && Number.isSafeInteger(value) && value >= parameter.min && value <= parameter.max;
    case 'choice': return typeof value === 'string' && parameter.choices.includes(value);
    case 'text': return typeof value === 'string' && (value !== '' || parameter.allow_empty === true)
      && !/\p{Cc}/u.test(value.replace(/[\r\n\t]/g, '')) && new TextEncoder().encode(value).length <= parameter.max_bytes;
  }
}

export function stageRuleCatalogSelection(
  value: string, detail: RuleCatalogDetailResponse, values: RuleParameterValues, saved?: EnvironmentCatalogPin,
): string {
  const section = detail.definition.kind;
  const pin = detail.selection;
  const rules = readSection(value, section)[section];
  const retained = saved?.id === pin.id && saved.version === pin.version;
  if (retained && !matchesCatalogPin(catalogSelector(saved).expected_catalog, pin)) {
    throw new Error('This rule version differs from the saved digest. Choose a new version to replace it.');
  }
  for (const [name, input] of Object.entries(values)) {
    if (!Object.hasOwn(detail.parameters, name) || !validRuleParameter(detail.parameters[name], input)) {
      throw new Error(`Rule parameter ${name} does not match the published type or limits.`);
    }
  }
  const entries = rules?.catalog?.selected ?? [];
  const selection = retained ? { id: pin.id, version: pin.version } : catalogSelector(pin);
  const replacement = entries.some(entry => entry.id === pin.id)
    ? entries.map(entry => entry.id === pin.id ? selection : entry) : [...entries, selection];
  const parameters = Object.entries(rules?.parameters ?? {}).filter(([id]) => id !== pin.id);
  if (Object.keys(values).length) parameters.push([pin.id, values]);
  return JSON.stringify({ ...rules, catalog: { ...rules?.catalog, selected: replacement }, parameters: Object.fromEntries(parameters) }, null, 2);
}

export function mcpCatalogDraft(value: string) {
  try {
    return readSection(value, 'mcps').mcps;
  } catch {
    return undefined;
  }
}

type InlineMcpLaunch = Pick<EnvironmentMcpDefinitionRemote, 'kind' | 'url'>
  | Pick<EnvironmentMcpDefinitionSandbox, 'kind' | 'executable' | 'args' | 'workdir'>;

type InlineMcpChange = { previous?: EnvironmentMcpDefinition; launch: InlineMcpLaunch; hasImage: boolean }
  | { previous: EnvironmentMcpDefinition };

function validMcpEndpoint(value: string) {
  if (/[\p{White_Space}\p{Cc}#]/u.test(value)) return false;
  try {
    const url = new URL(value);
    return (url.protocol === 'https:' || url.protocol === 'http:') && !!url.hostname && !url.username && !url.password;
  } catch {
    return false;
  }
}

export function stageInlineMcpServer(value: string, id: string, change: InlineMcpChange): string {
  const draft = mcpCatalogDraft(value);
  if (!draft) throw new Error('Check the configuration for MCP servers and permissions.');
  const servers = { ...draft.servers };
  const current = Object.hasOwn(servers, id) ? servers[id] : undefined;
  if (change.previous && !sameEnvironmentValue(current, change.previous)) {
    throw new Error('This MCP definition changed while editing. Reopen it to use the current draft.');
  }
  if (!('launch' in change)) {
    const permissions = { ...draft.permissions };
    delete servers[id];
    delete permissions[id];
    return JSON.stringify({ ...draft, servers, ...(draft.permissions ? { permissions } : {}) }, null, 2);
  }

  if (!/^[a-z0-9_-]{1,64}$/.test(id) || id === 'local' || id === 'builtin' || id.includes('__')) {
    throw new Error('Enter a valid MCP server ID using up to 64 lowercase letters, numbers, hyphens or underscores.');
  }
  if ((!change.previous && current) || draft.catalog?.selected?.some(entry => entry.id === id)) {
    throw new Error('An MCP server already uses this ID.');
  }
  const { launch } = change;
  if (current && current.kind !== launch.kind) throw new Error('The selected MCP transport changed while editing.');
  if (launch.kind === 'remote') {
    if (!validMcpEndpoint(launch.url)) throw new Error('Enter an HTTP or HTTPS endpoint without credentials or a fragment.');
  } else {
    if (!change.hasImage) throw new Error('Choose an image before adding a sandbox MCP server.');
    if (!launch.executable || /\p{Cc}/u.test(launch.executable) || launch.args?.some(arg => arg.includes('\0'))) {
      throw new Error('Enter a valid executable and argument vector.');
    }
    if (launch.workdir != null && (!launch.workdir.startsWith('/') || /\p{Cc}/u.test(launch.workdir)
      || launch.workdir.split('/').some(part => part === '.' || part === '..'))) {
      throw new Error('Enter an absolute working directory without dot components.');
    }
  }
  servers[id] = { ...current, ...launch };
  if (sameEnvironmentValue(current, servers[id])) return value;
  return JSON.stringify({ ...draft, servers }, null, 2);
}

export function mcpPermissionServerIds(draft: NonNullable<EnvironmentDraft['mcps']>): string[] {
  const ids = new Set([...Object.keys(draft.servers ?? {}), ...(draft.catalog?.selected ?? []).map(entry => entry.id)]);
  ids.delete('local');
  return ['local', ...[...ids].sort()];
}

export type McpPermissionChange = Pick<EnvironmentMcpPermissions, 'default' | 'enabled'>
  | { tool: string; decision: EnvironmentCapabilityDecision | 'inherit'; definition?: string };

export function stageMcpPermission(value: string, id: string, change: McpPermissionChange): string {
  const draft = mcpCatalogDraft(value);
  if (!draft) throw new Error('Check the configuration for MCP servers and permissions.');
  if (!mcpPermissionServerIds(draft).includes(id)) throw new Error('Choose a configured MCP server.');
  const permissions = { ...draft.permissions };
  const current = Object.hasOwn(permissions, id) ? permissions[id] : {};
  if ('tool' in change) {
    if (!change.tool.trim() || /[\p{Cc}]/u.test(change.tool)) throw new Error('Enter a valid MCP tool name.');
    const tools = Object.entries(current.tools ?? {}).filter(([name]) => name !== change.tool);
    if (change.decision !== 'inherit') tools.push([change.tool, change.decision]);
    // A pin approves one definition of an allowed tool; any other choice drops it.
    const { tool_pins, ...other } = current;
    const pins = Object.entries(tool_pins ?? {}).filter(([name]) => name !== change.tool);
    if (change.definition) pins.push([change.tool, change.definition]);
    permissions[id] = {
      ...other, tools: Object.fromEntries(tools), ...(pins.length ? { tool_pins: Object.fromEntries(pins) } : {}),
    };
  } else {
    permissions[id] = { ...current, ...change };
  }
  return JSON.stringify({ ...draft, permissions }, null, 2);
}

export function stageMcpCatalogSelection(
  value: string, pin: EnvironmentCatalogPin, input: McpCatalogInput, saved?: EnvironmentCatalogPin,
): string {
  const { catalog, catalog_configuration, ...other } = readSection(value, 'mcps').mcps ?? {};
  if (Object.hasOwn(other.servers ?? {}, pin.id)) throw new Error('An inline MCP server already uses this ID.');
  if (saved && !matchesCatalogPin(catalogSelector(saved).expected_catalog, pin)) {
    throw new Error('This version differs from the saved digest. Choose a new version to replace it.');
  }
  const next = saved ? { id: pin.id, version: pin.version } : catalogSelector(pin);
  const entries = catalog?.selected ?? [];
  const replacement = entries.some(item => item.id === pin.id)
    ? entries.map(item => item.id === pin.id ? next : item) : [...entries, next];
  const configuration = Object.entries(catalog_configuration ?? {}).filter(([id]) => id !== pin.id);
  if (Object.keys(input.values ?? {}).length || input.binding_id || Object.keys(input.secrets ?? {}).length) {
    configuration.push([pin.id, input]);
  }
  return JSON.stringify({
    ...other, catalog: { ...catalog, selected: replacement },
    ...(configuration.length ? { catalog_configuration: Object.fromEntries(configuration) } : {}),
  }, null, 2);
}

export function removeCatalogSelection(value: string, section: CatalogDraftSection, id: string): string {
  const draft = readSection(value, section);
  const entries = selected(draft, section);
  const remaining = entries.filter(entry => entry.id !== id);
  if (remaining.length === entries.length) return value;
  if (section === 'skills') return JSON.stringify({ ...draft.skills, selected: remaining }, null, 2);
  if (section !== 'mcps') {
    const { catalog, parameters, ...other } = draft[section] ?? {};
    const retained = Object.entries(parameters ?? {}).filter(([key]) => key !== id);
    return JSON.stringify({ ...other, catalog: { ...catalog, selected: remaining },
      ...(parameters ? { parameters: Object.fromEntries(retained) } : {}) }, null, 2);
  }
  const { catalog, catalog_configuration, permissions, ...other } = draft.mcps ?? {};
  const configuration = Object.entries(catalog_configuration ?? {}).filter(([key]) => key !== id);
  const overrides = Object.entries(permissions ?? {}).filter(([key]) => key !== id);
  return JSON.stringify({
    ...other, catalog: { ...catalog, selected: remaining },
    ...(configuration.length ? { catalog_configuration: Object.fromEntries(configuration) } : {}),
    ...(overrides.length ? { permissions: Object.fromEntries(overrides) } : {}),
  }, null, 2);
}

const availabilityLabels: Record<CatalogAvailability, string> = {
  [CatalogAvailability.AVAILABLE]: 'Verified',
  [CatalogAvailability.STALE]: 'Stale',
  [CatalogAvailability.UNVERIFIED]: 'Unverified',
  [CatalogAvailability.UNAVAILABLE]: 'Unavailable',
};

const refreshErrors: Record<CatalogRefreshError, string> = {
  [CatalogRefreshError.MISSING_SOURCE]: 'No registry source is configured.',
  [CatalogRefreshError.INVALID_SOURCE]: 'The configured registry source is invalid.',
  [CatalogRefreshError.POLICY_UNAVAILABLE]: 'Registry source policy is unavailable.',
  [CatalogRefreshError.REGISTRY_UNAVAILABLE]: 'The registry could not provide this catalog.',
  [CatalogRefreshError.VERIFICATION_FAILED]: 'The most recent catalog failed verification.',
  [CatalogRefreshError.LOCAL_UNAVAILABLE]: 'The local service could not complete the refresh.',
  [CatalogRefreshError.UNSUPPORTED]: 'Catalog verification is unavailable.',
};

export function catalogStatusText(status: CatalogStatus) {
  return { availability: availabilityLabels[status.availability], error: status.error ? refreshErrors[status.error] : null };
}
