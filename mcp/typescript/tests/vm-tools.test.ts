import {createServer as createHttpServer, type IncomingMessage, type ServerResponse} from 'node:http';
import type {AddressInfo} from 'node:net';
import {Client} from '@modelcontextprotocol/sdk/client/index.js';
import {InMemoryTransport} from '@modelcontextprotocol/sdk/inMemory.js';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import {createServer} from '../src/server.js';
import {accessList, authorization, capability, delegated, environmentId, fullScope} from './delegated-fixture.js';
import {lifecycleSelection, provision, routeFixtures, sandbox, vmId} from './host-fixtures.js';

const revisionId = '00000000-0000-4000-8000-000000000003';
const environment = {
  actor: 'operator', archived: false, reason: 'create a workspace', timestamp_unix_ms: 1,
  document: {identity: {id: environmentId, revision_id: revisionId, schema_version: 1}, specification: {name: 'dev'}},
};
const output = {exit_code: 0, stderr: {encoding: 'utf8', data: ''}, stdout: {encoding: 'utf8', data: 'ok'}};

interface RequestRecord {method: string; url: string; authorization?: string; body: Buffer}

async function body(request: IncomingMessage): Promise<Buffer> {
  const chunks: Buffer[] = [];
  for await (const chunk of request) chunks.push(Buffer.from(chunk));
  return Buffer.concat(chunks);
}

function json(response: ServerResponse, value: object, status = 200): void {
  response.writeHead(status, {'content-type': 'application/json'});
  response.end(JSON.stringify(value));
}

function structured(result: unknown): Record<string, unknown> {
  const call = result as {isError?: boolean; structuredContent?: Record<string, unknown>};
  expect(call.isError).not.toBe(true);
  return call.structuredContent ?? {};
}

describe('vm-tools', () => {
  const requests: RequestRecord[] = [];
  let gatewayUrl = '';
  let closeGateway: () => Promise<void>;
  let client: Client;
  let closeMcp: () => Promise<void>;

  beforeEach(async () => {
    requests.length = 0;
    const gateway = createHttpServer(async (request, response) => {
      const record: RequestRecord = {
        method: request.method ?? '', url: request.url ?? '', body: await body(request),
        ...(request.headers.authorization === undefined ? {} : {authorization: request.headers.authorization}),
      };
      requests.push(record);
      if (record.authorization !== authorization()) return json(response, {error: 'denied'}, 401);
      const path = new URL(record.url, 'http://gateway.test').pathname;
      if (path === '/agent-access/list') return json(response, accessList());
      if (path === `/environments/${environmentId}/info`) return json(response, environment);
      if (path === `/environments/${environmentId}/revisions/${revisionId}/readiness`) return json(response, {
        environment: {environment_id: environmentId, revision_id: revisionId}, startup_timeout_seconds: 0,
      });
      if (path.endsWith('/logs') && record.url.includes('tail=9')) {
        return json(response, {error: `must-not-leak ${capability}`, code: 'scope_denied'}, 403);
      }
      if (path.endsWith('/logs') && record.url.includes('tail=8')) {
        return json(response, {error: 'private', code: `unknown ${capability}`}, 409);
      }
      if (path === '/vms/list') return json(response, {sandboxes: [sandbox]});
      if (path === '/vms/create') return json(response, provision);
      if (path === `/vms/${vmId}/info`) return json(response, sandbox);
      if (path === `/vms/${vmId}/exec` || path === '/run') {
        return json(response, {
          exit_code: 0,
          stderr: {encoding: 'utf8', data: ''},
          stdout: {encoding: 'utf8', data: 'ok'},
        });
      }
      if (path === `/vms/${vmId}/files/content` && record.method === 'GET') {
        response.writeHead(200, {'content-type': 'application/octet-stream'});
        return response.end('hello');
      }
      if (path === `/vms/${vmId}/files/content` && record.method === 'POST') {
        return json(response, {success: true, size: record.body.byteLength, vm_path: '/root/b.bin', container_path: '/workspace/b.bin'});
      }
      const fixture = routeFixtures[`${record.method} ${path}`];
      if (fixture) return json(response, fixture);
      return json(response, {error: `unexpected ${record.method} ${record.url}`}, 404);
    });
    await new Promise<void>(resolve => gateway.listen(0, '127.0.0.1', resolve));
    const address = gateway.address() as AddressInfo;
    gatewayUrl = `http://127.0.0.1:${address.port}`;
    closeGateway = () => new Promise((resolve, reject) => gateway.close(error => error ? reject(error) : resolve()));

    const server = createServer({gatewayUrl, ...delegated, timeoutMs: 5_000}, fullScope);
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    client = new Client({name: 'vm-tools-test', version: '1'});
    await server.connect(serverTransport);
    await client.connect(clientTransport);
    closeMcp = async () => {
      await client.close();
      await server.close();
    };
  });

  afterEach(async () => {
    await closeMcp();
    await closeGateway();
  });

  const call = (name: string, args: Record<string, unknown> = {}) => client.callTool({name, arguments: args});
  const paths = () => requests.map(request => `${request.method} ${new URL(request.url, 'http://x').pathname}`);

  it('uses typed SDK lifecycle calls with the supplied bearer credential', async () => {
    expect(structured(await call('capsem_access_get'))).toEqual(accessList().access[0]);
    expect(structured(await call('capsem_vm_list'))).toEqual({sandboxes: [sandbox]});
    expect(structured(await call('capsem_vm_info', {vm_id: vmId}))).toEqual(sandbox);
    expect(structured(await call('capsem_vm_exec', {vm_id: vmId, command: 'printf ok', timeout_secs: 7}))).toEqual(output);
    expect(requests.every(request => request.authorization === authorization())).toBe(true);
    expect(JSON.parse(requests.at(-1)?.body.toString() ?? '')).toEqual({command: 'printf ok', timeout_secs: 7});
  });

  it('launches only the current revision of a named environment', async () => {
    expect(structured(await call('capsem_vm_create', {environment_id: environmentId, name: 'demo'}))).toEqual({vm_id: vmId, name: 'demo'});
    const {environment: selected, ...rest} = JSON.parse(requests.at(-1)?.body.toString() ?? '') as Record<string, unknown>;
    expect(selected).toEqual({environment_id: environmentId, revision_id: revisionId});
    // The service refuses any other field a delegate sends.
    expect(rest).toEqual({name: 'demo', persistent: true, cpus: null, ram_mb: null, env: null, networks: []});
    expect(structured(await call('capsem_vm_run', {environment_id: environmentId, command: 'id', timeout_secs: 3}))).toEqual(output);
    expect(JSON.parse(requests.at(-1)?.body.toString() ?? '')).toMatchObject({
      command: 'id', timeout_secs: 3, cpus: null, ram_mb: null, env: null,
      environment: {environment_id: environmentId, revision_id: revisionId},
    });
    expect(paths().filter(path => path.startsWith('POST'))).toEqual(['POST /vms/create', 'POST /run']);
  });

  it.each([
    ['capsem_vm_exec', {vm_id: vmId, command: 'true', timeout: 5}],
    ['capsem_vm_create', {environment_id: environmentId, image: 'docker://busybox'}],
    ['capsem_vm_create', {environment_id: environmentId, env: {A: 'b'}}],
    ['capsem_vm_list', {all: true}],
    ['capsem_vm_info', {vm_id: 'a-name'}],
  ])('refuses unknown or malformed arguments before any request (%s %j)', async (name, args) => {
    expect((await call(name, args)).isError).toBe(true);
    expect(requests).toEqual([]);
  });

  it('repeats the complete structured result as JSON text', async () => {
    const result = await call('capsem_vm_info', {vm_id: vmId}) as {content: {type: string; text: string}[]; structuredContent: unknown};
    expect(result.content).toHaveLength(1);
    expect(JSON.parse(result.content[0]!.text)).toEqual(result.structuredContent);
  });

  it('bounds a file read and reports what it returned', async () => {
    const path = '/workspace/a.txt';
    const whole = {path, encoding: 'utf8', size: 5, offset: 0, content: 'hello', truncated: false};
    expect(structured(await call('capsem_file_read', {vm_id: vmId, path}))).toEqual(whole);
    expect(structured(await call('capsem_file_read', {vm_id: vmId, path, offset: 1, max_bytes: 2})))
      .toEqual({...whole, offset: 1, content: 'el', truncated: true});
    expect(structured(await call('capsem_file_read', {vm_id: vmId, path, offset: 99}))).toEqual({...whole, offset: 99, content: ''});
  });

  it('writes binary file content through the SDK byte API', async () => {
    const written = await call('capsem_file_write', {vm_id: vmId, path: '/workspace/b.bin', encoding: 'base64', content: 'AAEC'});
    expect(structured(written)).toEqual({success: true, size: 3, vm_path: '/root/b.bin', container_path: '/workspace/b.bin'});
    expect(requests.at(-1)?.body).toEqual(Buffer.from([0, 1, 2]));
  });

  it('returns a known refusal code but never the gateway body', async () => {
    const refused = await call('capsem_vm_logs', {vm_id: vmId, tail: 9});
    expect(refused.isError).toBe(true);
    expect(refused.structuredContent).toEqual({error: {kind: 'http', status: 403, code: 'scope_denied'}});
    const unknown = await call('capsem_vm_logs', {vm_id: vmId, tail: 8});
    expect(unknown.structuredContent).toEqual({error: {kind: 'http', status: 409}});
    expect(JSON.stringify([refused, unknown])).not.toMatch(new RegExp(`${capability}|must-not-leak|private`));
  });

  it('routes the remaining lifecycle and record tools through typed SDK resources', async () => {
    const vm_id = vmId;
    for (const [name, args] of [
      ['capsem_vm_start', {vm_id}], ['capsem_vm_stop', {vm_id}],
      ['capsem_vm_delete', {vm_id}], ['capsem_vm_persist', {vm_id, name: 'saved'}],
      ['capsem_file_list', {vm_id, path: '/workspace', depth: 2}], ['capsem_vm_logs', {vm_id, grep: 'boot', tail: 3}],
      ['capsem_vm_timeline', {vm_id, layers: ['exec', 'net'], limit: 5}],
      ['capsem_vm_history', {vm_id, limit: 5, offset: 0, search: 'cargo'}],
      ['capsem_vm_stats', {vm_id}], ['capsem_vm_stats_detail', {vm_id}], ['capsem_container_status', {vm_id}],
    ] as const) structured(await call(name, args));
    expect(requests.filter(request => request.url.includes('/readiness?')).map(request => request.url))
      .toEqual([`/vms/${vmId}/readiness?intent=start`]);
    const start = requests.find(request => request.url === `/vms/${vmId}/start`);
    expect(JSON.parse(start?.body.toString() ?? '').expected).toEqual(lifecycleSelection);
    expect(requests.some(request => request.url.includes('layers=exec%2Cnet'))).toBe(true);
  });
});
