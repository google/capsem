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

function registerBrowse(
  server: McpServer,
  kind: 'skill' | 'rule' | 'mcp',
  subject: string,
  list: (options: CatalogListOptions) => Promise<object>,
): void {
  server.registerTool(`capsem_${kind}_list`, {
    description: `List ${subject} and the current catalog snapshot.`,
    inputSchema: page,
  }, ({after, limit}, extra) => toolCall(() => list({...pageOptions(after, limit), signal: extra.signal})));
  server.registerTool(`capsem_${kind}_search`, {
    description: `Search ${subject} by entry metadata.`,
    inputSchema: {...page, search: z.string().min(1)},
  }, ({after, limit, search}, extra) => toolCall(() =>
    list({...pageOptions(after, limit), search, signal: extra.signal})));
}

/** Published catalogs use the gateway's delegated discovery scope. */
export function registerCatalogTools(server: McpServer, hypervisor: Hypervisor): void {
  registerBrowse(server, 'skill', 'published skills', options => hypervisor.skills.list(options));
  registerBrowse(server, 'rule', 'published rules', options => hypervisor.rules.list(options));
  registerBrowse(server, 'mcp', 'published MCP templates', options => hypervisor.mcps.list(options));

  server.registerTool('capsem_skill_get', {
    description: 'Read the files for one published skill version using the catalog snapshot from list or search.',
    inputSchema: {skill_id: z.string().min(1), ...entry},
  }, ({skill_id, version, catalog}, extra) => toolCall(() =>
    hypervisor.skills.get(skill_id, version, catalog, {signal: extra.signal})));
  server.registerTool('capsem_rule_get', {
    description: 'Read the definition and parameters for one published rule version using the catalog snapshot from list or search.',
    inputSchema: {rule_id: z.string().min(1), ...entry},
  }, ({rule_id, version, catalog}, extra) => toolCall(() =>
    hypervisor.rules.get(rule_id, version, catalog, {signal: extra.signal})));
  server.registerTool('capsem_mcp_get', {
    description: 'Read one version of a published MCP template using the catalog snapshot from list or search.',
    inputSchema: {mcp_id: z.string().min(1), ...entry},
  }, ({mcp_id, version, catalog}, extra) => toolCall(() =>
    hypervisor.mcps.get(mcp_id, version, catalog, {signal: extra.signal})));
}
