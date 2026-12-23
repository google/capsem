import type {CatalogListOptions, Hypervisor} from '@capsem/sdk';
import {z} from 'zod';
import {defined, type RegisterTool} from './tools.js';

const page = {
  after: z.string().optional().describe('next_cursor from the previous page'),
  limit: z.number().int().min(1).max(64).optional().describe('Most entries to return'),
};
const searchPage = {...page, search: z.string().min(1).describe('Text to find in names and metadata')};
const entry = {
  version: z.string().min(1).describe('Version from the list or search result'),
  catalog: z.strictObject({
    reference: z.string(), digest: z.string(), snapshot: z.string(),
  }).describe('The catalog object from the same list or search result'),
};
const id = (kind: string) => z.string().min(1).describe(`${kind} ID from the list or search result`);

function options(query: {after?: string | undefined; limit?: number | undefined; search?: string | undefined}, signal: AbortSignal): CatalogListOptions {
  return {...defined(query), signal};
}

/** Published catalogs an environment can draw from. */
export function registerCatalogTools(registerTool: RegisterTool, hypervisor: Hypervisor): void {
  registerTool('capsem_skill_list', {
    description: 'List published skills.', effect: 'read', input: page,
  }, (query, {signal}) => hypervisor.skills.list(options(query, signal)));
  registerTool('capsem_skill_search', {
    description: 'Search published skills.', effect: 'read', input: searchPage,
  }, (query, {signal}) => hypervisor.skills.list(options(query, signal)));
  registerTool('capsem_skill_get', {
    description: 'Read the files of one published skill version.', effect: 'read', input: {skill_id: id('Skill'), ...entry},
  }, ({skill_id, version, catalog}, call) => hypervisor.skills.get(skill_id, version, catalog, call));

  registerTool('capsem_rule_list', {
    description: 'List published security rules.', effect: 'read', input: page,
  }, (query, {signal}) => hypervisor.rules.list(options(query, signal)));
  registerTool('capsem_rule_search', {
    description: 'Search published security rules.', effect: 'read', input: searchPage,
  }, (query, {signal}) => hypervisor.rules.list(options(query, signal)));
  registerTool('capsem_rule_get', {
    description: 'Read the definition and parameters of one published rule version.', effect: 'read',
    input: {rule_id: id('Rule'), ...entry},
  }, ({rule_id, version, catalog}, call) => hypervisor.rules.get(rule_id, version, catalog, call));

  registerTool('capsem_mcp_list', {
    description: 'List published MCP server templates.', effect: 'read', input: page,
  }, (query, {signal}) => hypervisor.mcps.list(options(query, signal)));
  registerTool('capsem_mcp_search', {
    description: 'Search published MCP server templates.', effect: 'read', input: searchPage,
  }, (query, {signal}) => hypervisor.mcps.list(options(query, signal)));
  registerTool('capsem_mcp_get', {
    description: 'Read one version of a published MCP server template.', effect: 'read', input: {mcp_id: id('Template'), ...entry},
  }, ({mcp_id, version, catalog}, call) => hypervisor.mcps.get(mcp_id, version, catalog, call));
}
