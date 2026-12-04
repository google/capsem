import type {CatalogListOptions, Hypervisor} from '@capsem/sdk';
import type {McpServer} from '@modelcontextprotocol/sdk/server/mcp.js';
import {z} from 'zod';
import {toolCall} from './results.js';

const page = {after: z.string().optional(), limit: z.number().int().min(1).max(64).optional()};
const entry = {
  version: z.string().min(1),
  catalog: z.strictObject({reference: z.string(), digest: z.string(), snapshot: z.string()}),
};

function pageOptions(after: string | undefined, limit: number | undefined): CatalogListOptions {
  return {
    ...(after === undefined ? {} : {after}),
    ...(limit === undefined ? {} : {limit}),
  };
}

const searchPage = {...page, search: z.string().min(1)};

/** Published catalogs use the gateway's delegated discovery scope. */
export function registerCatalogTools(server: McpServer, hypervisor: Hypervisor): void {
  server.registerTool('capsem_skill_list', {
    description: 'List published skills and the current catalog snapshot.',
    inputSchema: page,
  }, ({after, limit}, extra) => toolCall(() =>
    hypervisor.skills.list({...pageOptions(after, limit), signal: extra.signal})));
  server.registerTool('capsem_skill_search', {
    description: 'Search published skills by entry metadata.',
    inputSchema: searchPage,
  }, ({after, limit, search}, extra) => toolCall(() =>
    hypervisor.skills.list({...pageOptions(after, limit), search, signal: extra.signal})));
  server.registerTool('capsem_skill_get', {
    description: 'Read the files for one published skill version using the catalog snapshot from list or search.',
    inputSchema: {skill_id: z.string().min(1), ...entry},
  }, ({skill_id, version, catalog}, extra) => toolCall(() =>
    hypervisor.skills.get(skill_id, version, catalog, {signal: extra.signal})));

  server.registerTool('capsem_rule_list', {
    description: 'List published rules and the current catalog snapshot.',
    inputSchema: page,
  }, ({after, limit}, extra) => toolCall(() =>
    hypervisor.rules.list({...pageOptions(after, limit), signal: extra.signal})));
  server.registerTool('capsem_rule_search', {
    description: 'Search published rules by entry metadata.',
    inputSchema: searchPage,
  }, ({after, limit, search}, extra) => toolCall(() =>
    hypervisor.rules.list({...pageOptions(after, limit), search, signal: extra.signal})));
  server.registerTool('capsem_rule_get', {
    description: 'Read the definition and parameters for one published rule version using the catalog snapshot from list or search.',
    inputSchema: {rule_id: z.string().min(1), ...entry},
  }, ({rule_id, version, catalog}, extra) => toolCall(() =>
    hypervisor.rules.get(rule_id, version, catalog, {signal: extra.signal})));

  server.registerTool('capsem_mcp_list', {
    description: 'List published MCP templates and the current catalog snapshot.',
    inputSchema: page,
  }, ({after, limit}, extra) => toolCall(() =>
    hypervisor.mcps.list({...pageOptions(after, limit), signal: extra.signal})));
  server.registerTool('capsem_mcp_search', {
    description: 'Search published MCP templates by entry metadata.',
    inputSchema: searchPage,
  }, ({after, limit, search}, extra) => toolCall(() =>
    hypervisor.mcps.list({...pageOptions(after, limit), search, signal: extra.signal})));
  server.registerTool('capsem_mcp_get', {
    description: 'Read one version of a published MCP template using the catalog snapshot from list or search.',
    inputSchema: {mcp_id: z.string().min(1), ...entry},
  }, ({mcp_id, version, catalog}, extra) => toolCall(() =>
    hypervisor.mcps.get(mcp_id, version, catalog, {signal: extra.signal})));
}
