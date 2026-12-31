import {createServer as createHttpServer} from 'node:http';
import type {AddressInfo} from 'node:net';
import {Client} from '@modelcontextprotocol/sdk/client/index.js';
import {InMemoryTransport} from '@modelcontextprotocol/sdk/inMemory.js';
import {afterEach, beforeEach, describe, expect, it} from 'vitest';
import {createServer} from '../src/server.js';
import {authorization, delegated, environmentId, fullScope} from './delegated-fixture.js';

describe('contracts', () => {
  let client: Client;
  let closeAll: () => Promise<void>;
  const requests: {method: string; url: string; body: Buffer; bearer: string | undefined}[] = [];
  const vmId = '00000000-0000-4000-8000-000000000001';
  const revisionId = '00000000-0000-4000-8000-000000000003';
  const requestId = '00000000-0000-4000-8000-000000000004';
  const bindingId = '00000000-0000-4000-8000-000000000005';
  const specification = {name: 'review-workspace', variables: {EDITOR: 'vim'}};
  const receipt = {
    request_id: requestId, environment_id: environmentId, decision: 'pending',
    application: 'pending', observed_revision: 'abc123451234', result: null,
  };
  const vmMcps = `/vms/${vmId}/mcps`;
  const credentialInventory = `/vms/${vmId}/credentials`;
  const credentialRequest = `/vms/${vmId}/credentials/request`;
  const bindings = [{binding_id: bindingId, binding: {
    origin: 'https://review.example.test', placement: {kind: 'header', name: 'authorization'},
  }}];
  const scope = {vm_id: vmId, owner_generation: vmId};
  const catalog = {reference: 'registry.example.test/mcps:stable', digest: `sha256:${'a'.repeat(64)}`, snapshot: 'fixture-snapshot'};
  const metadata = {
    id: 'review', version: '1.0.0', name: 'Review', license: 'MIT', provenance: 'fixture', publisher: 'fixture',
    compatibility: {min_runtime_contract: 1}, status: 'active',
  };
  const selection = {
    id: metadata.id, version: metadata.version, catalog_reference: catalog.reference, resolved_digest: catalog.digest,
  };
  const skillFiles = {'SKILL.md': 'Review the proposed changes.'};
  const ruleDefinition = {kind: 'access', rule: {name: 'Reviewed endpoint', action: 'allow', match: 'http.host == "review.example.test"'}};
  const toolCallPath = `/vms/${vmId}/mcps/local/tools/echo/call`;
  const toolResult = {content: [{type: 'text', text: 'ordinary tool result'}], structuredContent: {echoed: true}};
  let toolResponse: unknown;

  beforeEach(async () => {
    requests.length = 0;
    toolResponse = {jsonrpc: '2.0', id: 1, result: toolResult};
    const gateway = createHttpServer(async (request, response) => {
      const chunks: Buffer[] = [];
      for await (const chunk of request) chunks.push(Buffer.from(chunk));
      const record = {
        method: request.method ?? '', url: request.url ?? '', body: Buffer.concat(chunks),
        bearer: request.headers.authorization,
      };
      requests.push(record);
      const path = new URL(record.url, 'http://gateway.test').pathname;
      const fixtures: Record<string, unknown> = {
        '/environments/list': {environments: [], next_cursor: 'next-environment'},
        [`/environments/${environmentId}/info`]: {
          actor: 'operator', archived: false, reason: 'create a workspace', timestamp_unix_ms: 1,
          document: {identity: {id: environmentId, revision_id: revisionId, schema_version: 1}, specification},
        },
        '/environments/create': receipt,
        [`/environments/${environmentId}/changes`]: receipt,
        [`/requests/${requestId}/status`]: receipt,
        [`/requests/${requestId}/resolve`]: receipt,
        [`/vms/${vmId}/info`]: {
          id: vmId, pid: 1, status: 'Running', available_actions: [],
          environment: {desired: {environment_id: environmentId, revision_id: revisionId}, owner_generation: vmId},
        },
        [credentialRequest]: {kind: 'review', request: receipt},
        [credentialInventory]: {bindings},
        '/skills/list': {catalog, skills: [metadata], next_cursor: 'fixture-cursor'},
        '/skills/review/info': {metadata, selection, files: skillFiles},
        '/rules/list': {catalog, rules: [{metadata, kind: 'access'}], next_cursor: 'fixture-cursor'},
        '/rules/review/info': {metadata, selection, definition: ruleDefinition, parameters: {}},
        '/mcps/list': {catalog, mcps: [{metadata, kind: 'remote'}], next_cursor: 'fixture-cursor'},
        '/mcps/review/info': {
          metadata,
          definition: {kind: 'remote', url: 'https://review.example.test/mcp'},
          selection,
        },
        [vmMcps]: {...scope, servers: [{name: 'local', kind: 'builtin', enabled: true, connected: true, tool_count: 1}]},
        [`${vmMcps}/local/tools`]: {...scope, server_id: 'local', tools: []},
        [`/vms/${vmId}/mcps/local/refresh`]: {vm_id: vmId, owner_generation: vmId, server_id: 'local'},
        [toolCallPath]: toolResponse,
      };
      if (!(path in fixtures)) return response.writeHead(404).end();
      response.setHeader('content-type', 'application/json');
      response.end(JSON.stringify(fixtures[path]));
    });
    await new Promise<void>(resolve => gateway.listen(0, '127.0.0.1', resolve));
    const port = (gateway.address() as AddressInfo).port;
    const server = createServer({gatewayUrl: `http://127.0.0.1:${port}`, ...delegated, timeoutMs: 5_000}, fullScope);
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    client = new Client({name: 'contracts-test', version: '1'});
    await server.connect(serverTransport);
    await client.connect(clientTransport);
    closeAll = async () => {
      await client.close();
      await server.close();
      await new Promise<void>((resolve, reject) => gateway.close(error => error ? reject(error) : resolve()));
    };
  });

  afterEach(async () => closeAll());

  it('submits scoped environment proposals and returns their pending receipts', async () => {
    const proposal = {request_id: requestId, reason: 'review an editor', specification};
    const target = {session_id: vmId, generation: vmId};
    const listed = await client.callTool({name: 'capsem_environment_list', arguments: {search: 'review', limit: 4}});
    expect(listed.structuredContent).toEqual({environments: [], next_cursor: 'next-environment'});
    const inspected = await client.callTool({name: 'capsem_environment_get', arguments: {environment_id: environmentId}});
    expect(inspected.structuredContent).toMatchObject({document: {identity: {id: environmentId}}});
    const created = await client.callTool({
      name: 'capsem_environment_create', arguments: {...proposal, vm_id: vmId},
    });
    const updated = await client.callTool({
      name: 'capsem_environment_update',
      arguments: {...proposal, environment_id: environmentId, base_revision_id: revisionId},
    });
    expect(created.structuredContent).toEqual(receipt);
    expect(updated.structuredContent).toEqual(receipt);
    expect(requests.map(({method, url, bearer}) => [method, new URL(url, 'http://gateway.test').pathname, bearer])).toEqual([
      ['GET', '/environments/list', authorization()],
      ['GET', `/environments/${environmentId}/info`, authorization()],
      ['GET', `/vms/${vmId}/info`, authorization()],
      ['POST', '/environments/create', authorization()],
      ['POST', `/environments/${environmentId}/changes`, authorization()],
    ]);
    expect(Object.fromEntries(new URL(requests[0]!.url, 'http://gateway.test').searchParams)).toEqual({search: 'review', limit: '4'});
    expect(JSON.parse(requests[3]!.body.toString())).toEqual({...proposal, requesting_sandbox: target});
    expect(JSON.parse(requests[4]!.body.toString())).toEqual({...proposal, base_revision_id: revisionId});
  });

  it('requires an exact create target and accepts only edit intent for update', async () => {
    const proposal = {request_id: requestId, reason: 'review an editor', specification};
    for (const call of [
      {name: 'capsem_environment_create', arguments: proposal},
      {name: 'capsem_environment_update', arguments: {
        ...proposal, environment_id: environmentId, base_revision_id: revisionId, operation: 'archive',
      }},
    ]) expect((await client.callTool(call)).isError).toBe(true);
    expect(requests).toEqual([]);
  });

  it('requests credential access for the exact sandbox and returns the review receipt', async () => {
    const result = await client.callTool({
      name: 'capsem_credential_request', arguments: {vm_id: vmId, binding_id: bindingId},
    });
    expect(result.structuredContent).toEqual({kind: 'review', request: receipt});
    expect(requests).toHaveLength(1);
    expect(requests[0]).toMatchObject({method: 'POST', url: credentialRequest, bearer: authorization()});
    expect(JSON.parse(requests[0]!.body.toString())).toEqual({binding_id: bindingId});
  });

  it('lists only the requested sandbox inventory through delegated access', async () => {
    const result = await client.callTool({name: 'capsem_credential_list', arguments: {vm_id: vmId}});
    expect(result.structuredContent).toEqual({bindings});
    expect(requests).toHaveLength(1);
    expect(requests[0]).toMatchObject({method: 'GET', url: credentialInventory, bearer: authorization()});
  });

  it('requests a credential by HTTPS origin and placement without requiring a binding ID', async () => {
    const binding = bindings[0]!.binding;
    const result = await client.callTool({
      name: 'capsem_credential_request', arguments: {vm_id: vmId, binding},
    });
    expect(result.structuredContent).toEqual({kind: 'review', request: receipt});
    expect(requests).toHaveLength(1);
    expect(requests[0]).toMatchObject({method: 'POST', url: credentialRequest, bearer: authorization()});
    expect(JSON.parse(requests[0]!.body.toString())).toEqual({binding});
  });

  it('refuses the retired unscoped tool without issuing a gateway request', async () => {
    expect((await client.listTools()).tools.some(tool => tool.name === 'capsem_mcp_call')).toBe(false);
    const result = await client.callTool({
      name: 'capsem_mcp_call',
      arguments: {server_id: 'local', tool_id: 'read_file', arguments: {path: '/tmp/x'}},
    });
    expect(result.isError).toBe(true);
    expect(requests).toEqual([]);
  });

  it('reads and withdraws only through the caller\'s own request routes', async () => {
    const read = await client.callTool({name: 'capsem_request_get', arguments: {request_id: requestId}});
    expect(read.structuredContent).toEqual(receipt);
    const cancelled = await client.callTool({name: 'capsem_request_cancel', arguments: {
      request_id: requestId, observed_revision: receipt.observed_revision, reason: 'superseded',
    }});
    expect(cancelled.structuredContent).toEqual(receipt);
    expect(requests.map(({method, url}) => [method, url])).toEqual([
      ['GET', `/requests/${requestId}/status`], ['POST', `/requests/${requestId}/resolve`],
    ]);
    expect(JSON.parse(requests[1]!.body.toString())).toEqual({
      observed_revision: receipt.observed_revision, reason: 'superseded', decision: 'cancel',
    });
  });

  it('describes every tool and argument and refuses unknown arguments', async () => {
    const {tools} = await client.listTools();
    for (const tool of tools) {
      expect(tool.name).toMatch(/^capsem_[a-z]+(_[a-z]+)+$/);
      expect(tool.description, tool.name).toBeTruthy();
      expect(tool.inputSchema.additionalProperties, tool.name).toBe(false);
      for (const [name, schema] of Object.entries(tool.inputSchema.properties ?? {})) {
        expect((schema as {description?: string}).description, `${tool.name}.${name}`).toBeTruthy();
        expect(name).not.toMatch(/^(id|session_id)$/);
      }
      expect(Object.keys(tool.annotations ?? {}).sort(), tool.name)
        .toEqual(['destructiveHint', 'idempotentHint', 'openWorldHint', 'readOnlyHint']);
    }
    const hints = (name: string) => tools.find(tool => tool.name === name)?.annotations;
    expect(hints('capsem_vm_list')).toMatchObject({readOnlyHint: true, destructiveHint: false});
    expect(hints('capsem_vm_delete')).toMatchObject({readOnlyHint: false, destructiveHint: true});
    expect(hints('capsem_vm_exec')).toMatchObject({destructiveHint: true, openWorldHint: true});
  });

  it('offers no tool a delegate could never use', async () => {
    const names = (await client.listTools()).tools.map(tool => tool.name);
    for (const topic of ['status', 'host', 'panic', 'triage', 'purge', 'fork', 'image', 'network', 'port', 'approve', 'inject', 'promote']) {
      expect(names.filter(name => name.includes(topic) && name !== 'capsem_container_status'), topic).toEqual([]);
    }
  });

  it('exposes MCP discovery through typed SDK calls', async () => {
    const calls = [
      {name: 'capsem_mcp_list', arguments: {limit: 4}},
      {name: 'capsem_mcp_search', arguments: {search: 'code review', after: 'fixture-cursor'}},
      {name: 'capsem_mcp_get', arguments: {mcp_id: 'review', version: '1.0.0', catalog}},
      {name: 'capsem_mcp_server_list', arguments: {vm_id: vmId}},
      {name: 'capsem_mcp_tool_list', arguments: {vm_id: vmId, server_id: 'local'}},
      {name: 'capsem_mcp_tool_search', arguments: {vm_id: vmId, server_id: 'local', search: 'word + space'}},
      {name: 'capsem_mcp_server_refresh', arguments: {vm_id: vmId, server_id: 'local'}},
    ];
    for (const call of calls) expect((await client.callTool(call)).isError, call.name).not.toBe(true);
    expect(requests.map(request => {
      const url = new URL(request.url, 'http://gateway.test');
      return [request.method, url.pathname, Object.fromEntries(url.searchParams)];
    })).toEqual([
      ['GET', '/mcps/list', {limit: '4'}],
      ['GET', '/mcps/list', {search: 'code review', after: 'fixture-cursor'}],
      ['GET', '/mcps/review/info', {version: '1.0.0', snapshot: catalog.snapshot}],
      ['GET', vmMcps, {}],
      ['GET', `${vmMcps}/local/tools`, {}],
      ['GET', `${vmMcps}/local/tools`, {search: 'word + space'}],
      ['POST', `${vmMcps}/local/refresh`, {}],
    ]);
  });

  it.each(['skill', 'rule'] as const)('browses a scoped %s catalog and reads the exact listed version', async kind => {
    const listed = await client.callTool({name: `capsem_${kind}_list`, arguments: {limit: 4}});
    expect(listed.structuredContent).toMatchObject({catalog, next_cursor: 'fixture-cursor'});
    const searched = await client.callTool({
      name: `capsem_${kind}_search`, arguments: {search: 'Review + changes', after: 'fixture-cursor'},
    });
    expect(searched.structuredContent).toEqual(listed.structuredContent);
    const args = {[`${kind}_id`]: 'review', version: '1.0.0', catalog};
    const found = await client.callTool({name: `capsem_${kind}_get`, arguments: args});
    expect(found.structuredContent).toEqual(kind === 'skill'
      ? {metadata, selection, files: skillFiles}
      : {metadata, selection, definition: ruleDefinition, parameters: {}});
    const changed = await client.callTool({name: `capsem_${kind}_get`, arguments: {
      ...args, catalog: {...catalog, digest: `sha256:${'b'.repeat(64)}`},
    }});
    expect(changed.isError).toBe(true);
    expect(requests.map(({method, url, bearer}) => {
      const parsed = new URL(url, 'http://gateway.test');
      return [method, parsed.pathname, Object.fromEntries(parsed.searchParams), bearer];
    })).toEqual([
      ['GET', `/${kind}s/list`, {limit: '4'}, authorization()],
      ['GET', `/${kind}s/list`, {search: 'Review + changes', after: 'fixture-cursor'}, authorization()],
      ['GET', `/${kind}s/review/info`, {version: '1.0.0', snapshot: catalog.snapshot}, authorization()],
      ['GET', `/${kind}s/review/info`, {version: '1.0.0', snapshot: catalog.snapshot}, authorization()],
    ]);
  });

  it('calls one tool in the requested VM and forwards its content', async () => {
    const result = await client.callTool({name: 'capsem_mcp_tool_call', arguments: {
      vm_id: vmId, server_id: 'local', tool_id: 'echo', arguments: {text: 'hello'},
    }});
    expect(result).toEqual(toolResult);
    expect(requests).toHaveLength(1);
    expect(requests[0]?.method).toBe('POST');
    expect(requests[0]?.url).toBe(toolCallPath);
    expect(JSON.parse(requests[0]!.body.toString())).toEqual({text: 'hello'});
  });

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
    for (const choice of [{}, {binding_id: bindingId, binding: bindings[0]!.binding}]) {
      const result = await client.callTool({name: 'capsem_credential_request', arguments: {vm_id: vmId, ...choice}});
      expect(result.isError).toBe(true);
      expect(result.structuredContent).toEqual({error: {kind: 'invalid_input'}});
    }
    expect(requests).toEqual([]);
  });
});
