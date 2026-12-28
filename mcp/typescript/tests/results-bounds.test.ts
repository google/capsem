import {HttpError, NetworkError} from '@capsem/sdk';
import {Client} from '@modelcontextprotocol/sdk/client/index.js';
import {InMemoryTransport} from '@modelcontextprotocol/sdk/inMemory.js';
import {McpServer} from '@modelcontextprotocol/sdk/server/mcp.js';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {DIAGNOSTICS_ENV, failure, success} from '../src/results.js';

afterEach(() => {vi.restoreAllMocks(); vi.unstubAllEnvs();});

it.each([1, 65_536])('repeats the complete structured content as text (%i Unicode units)', length => {
  const value = {path: '/workspace/result', content: '🧪'.repeat(length), nested: {complete: true}};
  const result = success(value);
  expect(result.content).toEqual([{type: 'text', text: JSON.stringify(value)}]);
  expect(result.structuredContent).toStrictEqual(value);
});

it('returns the complete result both ways through the standard MCP SDK', async () => {
  const value = {content: '🧪 complete result\n'.repeat(8192), nested: {complete: true}};
  const server = new McpServer({name: 'result-test', version: '1'});
  server.registerTool('result_probe', {description: 'Return the complete structured result'}, () => success(value));
  const client = new Client({name: 'result-client', version: '1'});
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  try {
    await server.connect(serverTransport);
    await client.connect(clientTransport);
    const result = await client.callTool({name: 'result_probe'});
    expect(result.isError).not.toBe(true);
    expect(JSON.parse((result.content as {text: string}[])[0]!.text)).toEqual(value);
    expect(result.structuredContent).toEqual(value);
  } finally {
    await client.close();
    await server.close();
  }
});

// stdout is the MCP protocol channel, so diagnostics go to stderr. The tool
// result keeps hiding the gateway's body, which may quote credentials.
it('logs the gateway status and body to stderr only when asked, never into the tool result', () => {
  const stderr = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
  const quiet = failure(new HttpError(403, 'denied for token abc123'));
  expect(JSON.stringify(quiet)).not.toContain('abc123');
  expect(stderr).not.toHaveBeenCalled();

  vi.stubEnv(DIAGNOSTICS_ENV, '1');
  const result = failure(new HttpError(403, 'denied for token abc123'));
  expect(JSON.stringify(result)).not.toContain('abc123');
  expect(result.structuredContent).toEqual({error: {kind: 'http', status: 403}});
  const logged = stderr.mock.calls.map(call => String(call[0])).join('');
  expect(logged).toContain('403');
  expect(logged).toContain('denied for token abc123');
});

describe('structured errors', () => {
  it.each([
    [new HttpError(403, 'secret response body'), 'http', 403],
    [new NetworkError(new Error('token-bearing low-level error')), 'network', undefined],
    [new TypeError('Invalid memory'), 'invalid_input', undefined],
    [new DOMException('caller secret', 'AbortError'), 'cancelled', undefined],
    [new DOMException('deadline detail', 'TimeoutError'), 'timeout', undefined],
    [new Error('internal secret'), 'internal', undefined],
  ])('returns machine-readable %s failures without raw causes', (error, kind, status) => {
    const result = failure(error);
    expect(result.isError).toBe(true);
    expect(result.structuredContent).toEqual({error: {kind, ...(status === undefined ? {} : {status})}});
    const encoded = JSON.stringify(result);
    expect(encoded).not.toContain('secret');
    expect(encoded).not.toContain('response body');
    expect(encoded).not.toContain('deadline detail');
  });
});
