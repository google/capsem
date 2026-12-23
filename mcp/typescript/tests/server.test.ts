import {spawn, spawnSync} from 'node:child_process';
import {createServer as createHttpServer} from 'node:http';
import type {AddressInfo} from 'node:net';
import {fileURLToPath} from 'node:url';
import {AgentOperation, type AgentAccessScope} from '@capsem/sdk';
import {Client} from '@modelcontextprotocol/sdk/client/index.js';
import {StdioClientTransport} from '@modelcontextprotocol/sdk/client/stdio.js';
import {InMemoryTransport} from '@modelcontextprotocol/sdk/inMemory.js';
import {describe, expect, it} from 'vitest';
import {offers} from '../src/access.js';
import {parseConfig, type Config} from '../src/config.js';
import {createServer} from '../src/server.js';
import {accessId, accessList, capability, delegated, environmentId, fullScope} from './delegated-fixture.js';

const url = ['--gateway-url', 'http://127.0.0.1:19222', '--access-id', accessId];

describe('host MCP foundation', () => {
  const cli = fileURLToPath(new URL('../dist/cli.js', import.meta.url));

  it('requires explicit delegated configuration and a bounded transport timeout', () => {
    expect(parseConfig([...url, '--timeout-ms', '45000'], {CAPSEM_AGENT_CAPABILITY: capability}))
      .toEqual({gatewayUrl: 'http://127.0.0.1:19222', ...delegated, timeoutMs: 45_000});
    for (const argv of [[], url, ['--timeout-ms', '5']]) {
      expect(() => parseConfig(argv, {})).toThrow(/gateway URL.*delegated.*capability/i);
    }
    for (const timeout of ['0', '-1', 'NaN', '9007199254740992']) {
      expect(() => parseConfig([...url, '--timeout-ms', timeout], {CAPSEM_AGENT_CAPABILITY: capability})).toThrow(/timeout/);
    }
    expect(() => parseConfig([...url, '--access-id', accessId], {CAPSEM_AGENT_CAPABILITY: capability})).toThrow(/duplicate/);
  });

  it.each([['--token', 'argv-secret'], ['--token=argv-secret', 'x']])(
    'refuses secret argv values without echo (%s)', (...flag) => {
      let message = '';
      try {parseConfig([...url, ...flag], {CAPSEM_AGENT_CAPABILITY: capability});} catch (error) {
        message = error instanceof TypeError ? error.message : 'not a TypeError';
      }
      expect(message).toMatch(/CAPSEM_AGENT_CAPABILITY/);
      expect(message).not.toContain('argv-secret');
    },
  );

  it('reports why startup failed on stderr without echoing values', () => {
    const result = spawnSync(process.execPath, [cli, ...url, '--token', 'argv-secret'], {
      encoding: 'utf8', env: {PATH: process.env.PATH ?? ''}, timeout: 10_000,
    });
    expect(result.status).toBe(1);
    expect(result.stdout).toBe('');
    expect(result.stderr).toMatch(/^capsem-mcp: .*CAPSEM_AGENT_CAPABILITY/);
    expect(result.stderr).not.toContain('argv-secret');
  });

  it('never lets programmatic callers select operator discovery or a naked operator token', async () => {
    const old = {gatewayUrl: 'http://127.0.0.1:19222', token: 'operator-secret', timeoutMs: 30_000};
    expect(() => createServer(old as unknown as Config, fullScope)).toThrow(/delegated.*capability/i);
    expect(() => createServer({...delegated, gatewayUrl: undefined as unknown as string, timeoutMs: 30_000}, fullScope)).toThrow(/explicit gateway URL/);
    const config = {...delegated, gatewayUrl: 'http://127.0.0.1:19222', timeoutMs: 30_000};
    Object.defineProperty(config, 'token', {get() {throw new Error('must not read operator token');}});
    await createServer(config, fullScope).close();
  });

  it('returns structured MCP errors without exposing credentials', async () => {
    const server = createServer({gatewayUrl: 'http://127.0.0.1:19222', ...delegated, timeoutMs: 30_000}, fullScope);
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const client = new Client({name: 'capsem-mcp-test', version: '1'});
    try {
      await server.connect(serverTransport);
      await client.connect(clientTransport);
      const result = await client.callTool({name: 'capsem_vm_list', arguments: {}});
      expect(result.isError).toBe(true);
      expect(JSON.stringify(result)).not.toContain(capability);
    } finally {
      await client.close();
      await server.close();
    }
  });

  async function gateway(status: number, body: object): Promise<{url: string; close: () => Promise<void>}> {
    const server = createHttpServer((_request, response) => {
      response.writeHead(status, {'content-type': 'application/json'}).end(JSON.stringify(body));
    });
    await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
    return {
      url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
      close: () => new Promise(resolve => {server.closeAllConnections(); server.close(() => resolve());}),
    };
  }

  it('serves only usable tools over the built executable stdout channel', async () => {
    const fake = await gateway(200, accessList({operations: [AgentOperation.DISCOVER], environment_ids: [], sessions: []}));
    const transport = new StdioClientTransport({
      command: process.execPath, args: [cli, '--gateway-url', fake.url, '--access-id', accessId],
      env: {PATH: process.env.PATH ?? '', CAPSEM_AGENT_CAPABILITY: capability}, stderr: 'pipe',
    });
    const client = new Client({name: 'capsem-mcp-test', version: '1'});
    try {
      await client.connect(transport);
      expect((await client.listTools()).tools.map(tool => tool.name).sort()).toEqual([
        'capsem_access_get', 'capsem_mcp_get', 'capsem_mcp_list', 'capsem_mcp_search', 'capsem_rule_get', 'capsem_rule_list',
        'capsem_rule_search', 'capsem_skill_get', 'capsem_skill_list', 'capsem_skill_search',
      ]);
    } finally {
      await client.close();
      await fake.close();
    }
  });

  it.each([
    [401, {error: 'private refusal'}, /refused.*expired or been revoked/],
    [500, {error: 'private failure'}, /HTTP 500/],
    [200, {access: []}, /failed to start/],
  ])('fails startup clearly when the gateway answers %i', async (status, body, message) => {
    const fake = await gateway(status, body);
    try {
      const child = spawn(process.execPath, [cli, '--gateway-url', fake.url, '--access-id', accessId], {
        env: {PATH: process.env.PATH ?? '', CAPSEM_AGENT_CAPABILITY: capability}, stdio: ['ignore', 'pipe', 'pipe'],
      });
      let out = '', err = '';
      child.stdout.on('data', chunk => {out += String(chunk);});
      child.stderr.on('data', chunk => {err += String(chunk);});
      expect(await new Promise(resolve => child.on('close', resolve))).toBe(1);
      expect(out).toBe('');
      expect(err).toMatch(message);
      expect(err).not.toMatch(new RegExp(`private|${capability}`));
    } finally {
      await fake.close();
    }
  });
});

describe('offers', () => {
  const vm = {session_id: '00000000-0000-4000-8000-0000000000a1', owner_generation: '00000000-0000-4000-8000-0000000000a2'};
  const all = Object.values(AgentOperation);
  const without = (...removed: AgentOperation[]) => all.filter(operation => !removed.includes(operation));
  const offered = (scope: AgentAccessScope) => Object.entries(offers(scope)).filter(([, yes]) => yes).map(([name]) => name).sort();

  it('offers a group only when the grant reaches something it could act on', () => {
    const none = {environment_ids: [], sessions: []};
    expect(offered(fullScope)).toEqual(
      ['cancel', 'discover', 'environments', 'execute', 'inspectVms', 'launch', 'manage', 'propose', 'proposeNew', 'run']);
    expect(offered({...none, operations: without(AgentOperation.LAUNCH)})).toEqual(['discover']);
    expect(offered({...none, sessions: [vm], operations: without(AgentOperation.LAUNCH)})).toEqual(
      ['cancel', 'discover', 'execute', 'inspectVms', 'propose', 'proposeNew']);
    expect(offered({...fullScope, operations: without(AgentOperation.INSPECT)})).toEqual(['discover']);
    expect(offered({...fullScope, operations: [AgentOperation.LAUNCH, AgentOperation.INSPECT]})).toEqual(
      ['environments', 'inspectVms', 'launch']);
    expect(fullScope.environment_ids).toEqual([environmentId]);
  });
});
