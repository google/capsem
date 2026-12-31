import {createServer as createHttpServer} from 'node:http';
import type {AddressInfo} from 'node:net';
import {Client} from '@modelcontextprotocol/sdk/client/index.js';
import {InMemoryTransport} from '@modelcontextprotocol/sdk/inMemory.js';
import {afterEach, beforeEach, expect, it} from 'vitest';
import {createServer} from '../src/server.js';
import {delegated, fullScope} from './delegated-fixture.js';

const vmId = '00000000-0000-4000-8000-000000000001';
const bindingId = '00000000-0000-4000-8000-000000000005';
const binding = {origin: 'https://review.example.test', placement: {kind: 'header', name: 'authorization'}};
const requests: string[] = [];
let toolResponse: unknown;
let client: Client;
let closeAll: () => Promise<void>;

beforeEach(async () => {
  requests.length = 0;
  const gateway = createHttpServer((request, response) => {
    requests.push(request.url ?? '');
    request.resume();
    response.setHeader('content-type', 'application/json');
    response.end(JSON.stringify(toolResponse));
  });
  await new Promise<void>(resolve => gateway.listen(0, '127.0.0.1', resolve));
  const port = (gateway.address() as AddressInfo).port;
  const server = createServer({gatewayUrl: `http://127.0.0.1:${port}`, ...delegated, timeoutMs: 5_000}, fullScope);
  const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
  client = new Client({name: 'tool-results-test', version: '1'});
  await server.connect(serverTransport);
  await client.connect(clientTransport);
  closeAll = async () => {
    await client.close();
    await server.close();
    await new Promise<void>((resolve, reject) => gateway.close(error => error ? reject(error) : resolve()));
  };
});

afterEach(async () => closeAll());

it('reports a tool that failed as a failure, with what the server said', async () => {
  const error = {code: -32602, message: 'unknown argument'};
  for (const response of [{error}, {result: null, error}]) {
    toolResponse = response;
    const result = await client.callTool({name: 'capsem_mcp_tool_call', arguments: {
      vm_id: vmId, server_id: 'local', tool_id: 'echo', arguments: {},
    }});
    expect(result.isError).toBe(true);
    expect(result.structuredContent).toEqual({error});
    expect(result.content).toEqual([{type: 'text', text: JSON.stringify(error)}]);
  }
});

it('never presents a malformed tool answer as a success, or quotes it', async () => {
  const malformed = [
    {}, null, 'private-body', {error: null}, {result: null, error: null},
    {result: {content: 'private-body'}}, {result: {content: [{type: 'unknown', text: 'private-body'}]}},
  ];
  for (const response of malformed) {
    toolResponse = response;
    const result = await client.callTool({name: 'capsem_mcp_tool_call', arguments: {
      vm_id: vmId, server_id: 'local', tool_id: 'echo', arguments: {},
    }});
    expect(result.isError, JSON.stringify(response)).toBe(true);
    expect(JSON.stringify(result)).not.toContain('private-body');
  }
});

it('asks for a credential by one identity, never two or none', async () => {
  for (const choice of [{}, {binding_id: bindingId, binding}]) {
    const result = await client.callTool({name: 'capsem_credential_request', arguments: {vm_id: vmId, ...choice}});
    expect(result.isError).toBe(true);
    expect(result.structuredContent).toEqual({error: {kind: 'invalid_input'}});
  }
  expect(requests).toEqual([]);
});
