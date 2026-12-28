import {ErrorCode, HttpError, NetworkError} from '@capsem/sdk';
import type {CallToolResult} from '@modelcontextprotocol/sdk/types.js';

/** Set to any value to write gateway failure bodies to stderr. */
export const DIAGNOSTICS_ENV = 'CAPSEM_MCP_DEBUG';

/**
 * The complete value, structured and as JSON text. The MCP specification asks
 * for both: a client that reads only `content` would otherwise see an empty
 * success. The text is never shortened, so the two always agree.
 */
export function success(value: object): CallToolResult {
  return {
    content: [{type: 'text', text: JSON.stringify(value)}],
    // MCP accepts a plain object only, and an SDK result may be a class instance.
    structuredContent: {...value},
  };
}

/** Only codes this SDK knows; the rest of the body may quote private values. */
function knownCode(body: string): ErrorCode | undefined {
  try {
    const envelope: unknown = JSON.parse(body);
    if (envelope !== null && typeof envelope === 'object' && 'code' in envelope) {
      return Object.values(ErrorCode).find(code => code === envelope.code);
    }
  } catch { /* Non-JSON errors carry no code. */ }
  return undefined;
}

export function failure(error: unknown): CallToolResult {
  let message = 'Gateway request failed';
  let detail: {kind: string; status?: number; code?: ErrorCode} = {kind: 'internal'};
  if (error instanceof HttpError) {
    const code = knownCode(error.body);
    message = `Gateway returned HTTP ${error.status}${code === undefined ? '' : ` (${code})`}`;
    detail = {kind: 'http', status: error.status, ...(code === undefined ? {} : {code})};
    // stdout is the protocol channel and stderr stays quiet in normal
    // operation (an expected denial is an ordinary tool error), so the body
    // is written only when the operator asks for diagnostics. It can quote
    // credentials, which is also why it never reaches the tool result.
    if (process.env[DIAGNOSTICS_ENV]) {
      process.stderr.write(`capsem-mcp: gateway HTTP ${error.status}: ${error.body}\n`);
    }
  } else if (error instanceof NetworkError) {
    message = 'Gateway connection failed';
    detail = {kind: 'network'};
  } else if (error instanceof TypeError) {
    message = error.message;
    detail = {kind: 'invalid_input'};
  } else if (error instanceof Error && error.name === 'AbortError') {
    message = 'Gateway request cancelled';
    detail = {kind: 'cancelled'};
  } else if (error instanceof Error && error.name === 'TimeoutError') {
    message = 'Gateway request deadline exceeded';
    detail = {kind: 'timeout'};
  }
  return {content: [{type: 'text', text: message}], structuredContent: {error: detail}, isError: true};
}
