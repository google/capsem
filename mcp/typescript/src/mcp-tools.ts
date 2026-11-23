import type {Hypervisor} from '@capsem/sdk';
import type {McpServer} from '@modelcontextprotocol/sdk/server/mcp.js';
import {CallToolResultSchema, type CallToolResult} from '@modelcontextprotocol/sdk/types.js';
import {z} from 'zod';
import {failure, toolCall} from './results.js';

const serverId = z.string().min(1);
const vmId = z.string().uuid();

function toolResult(response: unknown): CallToolResult {
  if (typeof response !== 'object' || response === null) throw new Error('Invalid tool response');
  if ('result' in response && CallToolResultSchema.safeParse(response.result).success) {
    return response.result as CallToolResult;
  }
  if ('error' in response && response.error !== null) {
    return {content: [], isError: true, structuredContent: {error: response.error}};
  }
  throw new Error('Invalid tool response');
}

/** Live tools in an explicitly selected sandbox. */
export function registerMcpTools(server: McpServer, hypervisor: Hypervisor): void {
  server.registerTool('capsem_mcp_servers', {
    description: 'List MCP servers and discovery status in the selected running sandbox.',
    inputSchema: {vm_id: vmId},
  }, ({vm_id}, extra) => toolCall(() => hypervisor.vm({id: vm_id}).mcps({signal: extra.signal})));
  server.registerTool('capsem_mcp_tool_list', {
    description: 'List live tool definitions from one MCP server in the selected running sandbox.',
    inputSchema: {vm_id: vmId, server_id: serverId},
  }, ({vm_id, server_id}, extra) => toolCall(() =>
    hypervisor.vm({id: vm_id}).mcpTools(server_id, {signal: extra.signal})));
  server.registerTool('capsem_mcp_tool_search', {
    description: 'Search live tool names and descriptions on one MCP server in the selected running sandbox.',
    inputSchema: {vm_id: vmId, server_id: serverId, search: z.string().min(1)},
  }, ({vm_id, server_id, search}, extra) => toolCall(() =>
    hypervisor.vm({id: vm_id}).mcpTools(server_id, {search, signal: extra.signal})));
  server.registerTool('capsem_mcp_tool_call', {
    description: 'Call a configured MCP tool through the selected running sandbox and its MCP policy.',
    inputSchema: {
      vm_id: vmId,
      server_id: serverId,
      tool_id: z.string().min(1).describe('Original tool name from the sandbox MCP inventory'),
      arguments: z.record(z.string(), z.json()),
    },
  }, async ({vm_id, server_id, tool_id, arguments: args}, extra) => {
    try {
      const response = await hypervisor.vm({id: vm_id}).callMcpTool(server_id, tool_id, args, {signal: extra.signal});
      return toolResult(response);
    } catch (error) {
      return failure(error);
    }
  });
  server.registerTool('capsem_mcp_refresh', {
    description: 'Refresh discovery for one MCP server in the selected running sandbox.',
    inputSchema: {vm_id: vmId, server_id: serverId},
  }, ({vm_id, server_id}, extra) => toolCall(() =>
    hypervisor.vm({id: vm_id}).refreshMcpServer(server_id, {signal: extra.signal})));
}
