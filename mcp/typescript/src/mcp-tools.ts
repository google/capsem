import type {Hypervisor} from '@capsem/sdk';
import {CallToolResultSchema, type CallToolResult} from '@modelcontextprotocol/sdk/types.js';
import {z} from 'zod';
import type {Offers} from './access.js';
import {ToolResult, vmId, type RegisterTool} from './tools.js';

const server = {vm_id: vmId, server_id: z.string().min(1).describe('Server name from capsem_mcp_server_list')};

function toolResult(response: unknown): CallToolResult {
  if (typeof response !== 'object' || response === null) throw new Error('Invalid tool response');
  if ('result' in response && CallToolResultSchema.safeParse(response.result).success) {
    return response.result as CallToolResult;
  }
  if ('error' in response && response.error !== null) {
    return {content: [{type: 'text', text: JSON.stringify(response.error)}], isError: true, structuredContent: {error: response.error}};
  }
  throw new Error('Invalid tool response');
}

/** MCP servers and tools inside one running VM. */
export function registerMcpTools(registerTool: RegisterTool, hypervisor: Hypervisor, offered: Offers): void {
  if (offered.inspectVms) {
    registerTool('capsem_mcp_server_list', {
      description: 'List the MCP servers of a running VM and whether each is connected.', effect: 'read', input: {vm_id: vmId},
    }, ({vm_id}, options) => hypervisor.vm({id: vm_id}).mcps(options));
    registerTool('capsem_mcp_tool_list', {
      description: 'List the tools of one MCP server in a running VM.', effect: 'read', input: server,
    }, ({vm_id, server_id}, options) => hypervisor.vm({id: vm_id}).mcpTools(server_id, options));
    registerTool('capsem_mcp_tool_search', {
      description: 'Search tool names and descriptions on one MCP server in a running VM.', effect: 'read',
      input: {...server, search: z.string().min(1).describe('Text to find in tool names and descriptions')},
    }, ({vm_id, server_id, search}, {signal}) => hypervisor.vm({id: vm_id}).mcpTools(server_id, {search, signal}));
  }
  if (offered.execute) {
    registerTool('capsem_mcp_tool_call', {
      description: 'Call an MCP tool through a running VM, under that VM\'s MCP policy.', effect: 'execute',
      input: {
        ...server,
        tool_id: z.string().min(1).describe('Original tool name from capsem_mcp_tool_list'),
        arguments: z.record(z.string(), z.json()).describe('Arguments the tool expects'),
      },
    }, async ({vm_id, server_id, tool_id, arguments: args}, options) =>
      new ToolResult(toolResult(await hypervisor.vm({id: vm_id}).callMcpTool(server_id, tool_id, args, options))));
    registerTool('capsem_mcp_server_refresh', {
      description: 'Rediscover the tools of one MCP server in a running VM.', effect: 'set', input: server,
    }, ({vm_id, server_id}, options) => hypervisor.vm({id: vm_id}).refreshMcpServer(server_id, options));
  }
}
