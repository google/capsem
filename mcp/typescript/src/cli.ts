#!/usr/bin/env node

import {HttpError, NetworkError} from '@capsem/sdk';
import {StdioServerTransport} from '@modelcontextprotocol/sdk/server/stdio.js';
import {readAccess} from './access.js';
import {parseConfig} from './config.js';
import {createServer} from './server.js';

async function main(): Promise<void> {
  const config = parseConfig(process.argv.slice(2));
  const {scope} = await readAccess(config);
  await createServer(config, scope).connect(new StdioServerTransport());
}

/** Never quotes a value, a response body or a low-level cause. */
function reason(error: unknown): string {
  if (error instanceof TypeError) return error.message;
  if (error instanceof HttpError && (error.status === 401 || error.status === 403)) {
    return 'delegated access was refused; it may have expired or been revoked, so ask the operator for new access';
  }
  if (error instanceof HttpError) return `the gateway answered HTTP ${error.status} at startup`;
  if (error instanceof NetworkError) return 'the gateway is unreachable; check that Capsem is running';
  return 'failed to start';
}

main().catch((error: unknown) => {
  // stdout is reserved for MCP frames.
  process.stderr.write(`capsem-mcp: ${reason(error)}\n`);
  process.exitCode = 1;
});
