import {CredentialHttpBindingSchema, EnvironmentDraftSchema, type Hypervisor} from '@capsem/sdk';
import type {McpServer} from '@modelcontextprotocol/sdk/server/mcp.js';
import {z} from 'zod';
import {toolCall} from './results.js';

const proposal = {
  request_id: z.uuidv4().describe('Keep this ID when retrying the same request'),
  specification: EnvironmentDraftSchema,
  reason: z.string().min(1),
};

/** Saved blueprints and proposals use the caller's existing gateway scope. */
export function registerEnvironmentTools(server: McpServer, hypervisor: Hypervisor): void {
  server.registerTool('capsem_list_credentials', {
    description: 'List credential binding IDs, HTTPS origins, and placements already authorized for this running sandbox.',
    inputSchema: z.strictObject({session_id: z.uuid()}),
  }, ({session_id}, extra) => toolCall(() =>
    hypervisor.credentials.listForVm(session_id, {signal: extra.signal})));

  server.registerTool('capsem_request_credential', {
    description: 'Request a credential using a registered binding ID or an exact HTTPS origin and request placement. Repeat the request to check the same sandbox review or retrieve the approved reference.',
    inputSchema: z.strictObject({
      session_id: z.uuid(),
      binding_id: z.uuid().optional(),
      binding: CredentialHttpBindingSchema.optional(),
    }),
  }, ({session_id, binding_id, binding}, extra) => toolCall(() => {
    const selected = binding_id ?? binding;
    if (selected === undefined || (binding_id !== undefined && binding !== undefined)) {
      throw new TypeError('Select either a credential binding ID or an exact HTTPS binding.');
    }
    return hypervisor.credentials.requestAccess(session_id, selected, {signal: extra.signal});
  }));

  server.registerTool('capsem_environment_list', {
    description: 'List saved environments visible to this caller. Follow next_cursor to continue a search.',
    inputSchema: z.strictObject({
      search: z.string().min(1).optional(),
      after: z.string().min(1).optional(),
      limit: z.number().int().min(1).max(64).optional(),
    }),
  }, ({search, after, limit}, extra) => toolCall(() => hypervisor.environments.list({
    ...(search === undefined ? {} : {search}),
    ...(after === undefined ? {} : {after}),
    ...(limit === undefined ? {} : {limit}),
    signal: extra.signal,
  })));

  server.registerTool('capsem_environment_get', {
    description: 'Read a saved environment and its current revision.',
    inputSchema: z.strictObject({environment_id: z.uuid()}),
  }, ({environment_id}, extra) => toolCall(() =>
    hypervisor.environments.info(environment_id, {signal: extra.signal})));

  server.registerTool('capsem_environment_create', {
    description: 'Propose a new environment for the selected running sandbox. Operator approval creates its isolated fork.',
    inputSchema: z.strictObject({
      ...proposal,
      requesting_sandbox: z.strictObject({session_id: z.uuid(), generation: z.uuid()}),
    }),
  }, (request, extra) => toolCall(() =>
    hypervisor.environments.create(request, {signal: extra.signal})));

  server.registerTool('capsem_environment_update', {
    description: 'Propose changes to the exact saved revision of the requesting sandbox for operator review.',
    inputSchema: z.strictObject({...proposal, environment_id: z.uuid(), base_revision_id: z.uuid()}),
  }, ({environment_id, ...request}, extra) => toolCall(() =>
    hypervisor.environments.change(environment_id, request, {signal: extra.signal})));
}
