import {createRequire} from 'node:module';
import {delegatedBearer, Hypervisor, type AgentAccessScope} from '@capsem/sdk';
import {Transport} from '@capsem/sdk/transport';
import {McpServer} from '@modelcontextprotocol/sdk/server/mcp.js';
import {offers, readAccess} from './access.js';
import {registerCatalogTools} from './catalog-tools.js';
import type {Config} from './config.js';
import {registerEnvironmentTools} from './environment-tools.js';
import {registerFileTools} from './file-tools.js';
import {registerMcpTools} from './mcp-tools.js';
import {registerRequestTools} from './request-tools.js';
import {registrar} from './tools.js';
import {registerVmTools} from './vm-tools.js';

const manifest = createRequire(import.meta.url)('../package.json') as {version: string};

/** Registers only the tools this grant can use; `scope` is the gateway's own answer. */
export function createServer(config: Config, scope: AgentAccessScope): McpServer {
  if (typeof config.gatewayUrl !== 'string' || !config.gatewayUrl) throw new TypeError('explicit gateway URL is required');
  // This boundary also serves programmatic callers: never accept a naked
  // operator token or let an absent URL select SDK local discovery.
  const token = delegatedBearer(config.accessId, config.capability);
  const hypervisor = new Hypervisor(config.gatewayUrl, token, {timeoutMs: config.timeoutMs});
  const server = new McpServer({name: 'capsem-mcp', version: manifest.version});
  const registerTool = registrar(server), offered = offers(scope);
  registerTool('capsem_access_get', {
    description: 'Read what this connection may do: its operations, the environment IDs it can launch and its expiry.',
    effect: 'read', input: {},
  }, (_input, {signal}) => readAccess(config, signal));
  registerVmTools(registerTool, hypervisor, offered);
  if (offered.manage) registerFileTools(registerTool, hypervisor);
  registerEnvironmentTools(registerTool, hypervisor, offered, scope);
  registerRequestTools(registerTool, hypervisor, new Transport(config.gatewayUrl, token, {timeoutMs: config.timeoutMs}), offered);
  registerMcpTools(registerTool, hypervisor, offered);
  if (offered.discover) registerCatalogTools(registerTool, hypervisor);
  return server;
}
