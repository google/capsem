import {expect, it} from 'vitest';
import {Hypervisor} from '../src/index.js';
import {gateway} from './gateway.js';

const requestId = '00000000-0000-4000-8000-000000000001';
const environmentId = '00000000-0000-4000-8000-000000000002';

it('lists selected skill pins and rejects detail with substituted metadata', async () => {
  const revision = {environment_id: environmentId, revision_id: requestId};
  const selection = {id: 'review', version: '1.0.0', catalog_reference: 'registry.example/skills:stable', resolved_digest: `sha256:${'0'.repeat(64)}`};
  const metadata = {id: 'review', version: '1.0.0', name: 'Review', publisher: 'Fixture', provenance: 'Fixture catalog',
    license: 'Apache-2.0', compatibility: {min_runtime_contract: 1}, status: 'active'};
  const files = {'SKILL.md': 'review fixture\n', 'references/notes.md': 'notes\n'};
  const detail = {revision, selection, metadata, files, discovery_fresh: false};
  let payload: unknown = {revision, discovery_fresh: false, skills: [{selection, metadata, availability: 'available'}]};
  await gateway((_request, reply) => reply.end(JSON.stringify(payload)), async (url, received) => {
    const hv = new Hypervisor(url, 'token');
    try {
      expect((await hv.environments.skills(revision, {search: 'fixture', limit: 12})).skills[0]?.selection).toEqual(selection);
      const query = new URL(received[0]!.url, url).searchParams;
      expect(query.get('revision_id')).toBe(requestId);
      expect(query.get('search')).toBe('fixture');
      expect(query.get('limit')).toBe('12');
      payload = detail;
      expect((await hv.environments.skill(revision, 'review')).files).toEqual(files);
      expect(received[1]?.url).toBe(`/environments/${environmentId}/skills/review/info?revision_id=${requestId}`);
      for (const invalid of [
        {...detail, selection: {...selection, id: 'other'}},
        {...detail, metadata: {...metadata, id: 'other'}},
        {...detail, metadata: {...metadata, version: '2.0.0'}},
      ]) {
        payload = invalid;
        await expect(hv.environments.skill(revision, 'review')).rejects.toThrow('skill identity changed');
      }
    } finally { hv.close(); }
  });
});

it('correlates applied VM skills with the requested owner and revision', async () => {
  const revision = {environment_id: environmentId, revision_id: requestId};
  const selection = {id: 'review', version: '1.0.0', catalog_reference: 'registry.example/skills:stable', resolved_digest: `sha256:${'0'.repeat(64)}`};
  const metadata = {id: 'review', version: '1.0.0', name: 'Review', publisher: 'Fixture', provenance: 'Fixture catalog',
    license: 'Apache-2.0', compatibility: {min_runtime_contract: 1}, status: 'active'};
  const files = {'SKILL.md': 'applied fixture\n'};
  const scope = {vm_id: 'vm-1', owner_generation: requestId};
  const page = {...scope, revision, skills: [], discovery_fresh: true};
  const detail = {revision, selection, metadata, files, discovery_fresh: true};
  let payload: unknown = page;
  await gateway((_request, reply) => reply.end(JSON.stringify(payload)), async (url, received) => {
    const hv = new Hypervisor(url, 'token');
    try {
      const vm = hv.vm({id: 'vm-1'});
      expect(await vm.skills({revisionId: requestId, limit: 1})).toEqual(page);
      const query = new URL(received[0]!.url, url);
      expect(query.pathname).toBe('/vms/vm-1/skills/list');
      expect(query.searchParams.get('revision_id')).toBe(requestId);
      expect(query.searchParams.get('limit')).toBe('1');
      payload = {...page, revision: null};
      await expect(vm.skills({revisionId: requestId})).rejects.toThrow('revision identity changed');
      expect((await vm.skills()).revision).toBeNull();
      payload = {...page, vm_id: 'vm-2'};
      await expect(vm.skills()).rejects.toThrow('revision identity changed');

      payload = {...scope, skill: detail};
      expect((await vm.skill('review', {revisionId: requestId})).skill.files).toEqual(files);
      expect(received.at(-1)?.url).toBe(`/vms/vm-1/skills/review/info?revision_id=${requestId}`);
      expect((await vm.skill('review')).owner_generation).toBe(requestId);
      await expect(vm.skill('review', {revisionId: environmentId})).rejects.toThrow('skill identity changed');
      for (const invalid of [
        {...scope, vm_id: 'vm-2', skill: detail},
        {...scope, skill: {...detail, selection: {...selection, id: 'other'}}},
        {...scope, skill: {...detail, metadata: {...metadata, id: 'other'}}},
        {...scope, skill: {...detail, metadata: {...metadata, version: '2.0.0'}}},
      ]) {
        payload = invalid;
        await expect(vm.skill('review')).rejects.toThrow('skill identity changed');
      }
    } finally { hv.close(); }
  });
});

it('checks the VM and server identity of live MCP inventory', async () => {
  const scope = {vm_id: 'vm-1', owner_generation: requestId};
  const inputSchema = {type: 'object', properties: {query: {type: 'string'}}};
  let payload: unknown = {...scope, servers: []};
  await gateway((_request, reply) => reply.end(JSON.stringify(payload)), async (url, received) => {
    const hv = new Hypervisor(url, 'token');
    try {
      const vm = hv.vm({id: 'vm-1'});
      expect((await vm.mcps()).owner_generation).toBe(requestId);
      expect((await vm.mcps({timeoutMs: 1000})).vm_id).toBe('vm-1');
      expect(received.at(-1)?.url).toBe('/vms/vm-1/mcps');
      payload = {...scope, vm_id: 'vm-2', servers: []};
      await expect(vm.mcps()).rejects.toThrow('inventory identity changed');
      payload = {...scope, server_id: 'library', tools: [{
        namespaced_name: 'library__search', original_name: 'search',
        input_schema: inputSchema, definition_digest: 'observed', definition_pin: 'not_recorded',
      }]};
      expect((await vm.mcpTools('library')).tools[0]?.input_schema).toEqual(inputSchema);
      expect(received.at(-1)?.url).toBe('/vms/vm-1/mcps/library/tools');
      expect((await vm.mcpTools('library', {search: 'SEARCH &'})).tools[0]?.original_name).toBe('search');
      const request = new URL(received.at(-1)?.url ?? '', 'http://gateway.test');
      expect(request.searchParams.get('search')).toBe('SEARCH &');
      await expect(vm.mcpTools('other')).rejects.toThrow('inventory identity changed');
      payload = {...scope, vm_id: 'vm-2', server_id: 'library', tools: []};
      await expect(vm.mcpTools('library', {timeoutMs: 1000})).rejects.toThrow('inventory identity changed');

      const args = {query: 'read only'};
      payload = {jsonrpc: '2.0', id: 1, result: {content: [{type: 'text', text: 'book'}]}};
      expect(await vm.callMcpTool('library', 'search', args)).toEqual(payload);
      expect(received.at(-1)?.method).toBe('POST');
      expect(received.at(-1)?.url).toBe('/vms/vm-1/mcps/library/tools/search/call');
      expect(JSON.parse(received.at(-1)?.body.toString() ?? '')).toEqual(args);
      payload = {jsonrpc: '2.0', id: 2, error: {code: -32000, message: 'blocked by sandbox policy'}};
      expect(await vm.callMcpTool('library', 'search', args, {timeoutMs: 1000})).toEqual(payload);

      payload = {...scope, server_id: 'library'};
      expect(await vm.refreshMcpServer('library')).toEqual(payload);
      expect(received.at(-1)?.method).toBe('POST');
      expect(received.at(-1)?.url).toBe('/vms/vm-1/mcps/library/refresh');
      expect(received.at(-1)?.body.length).toBe(0);
      await expect(vm.refreshMcpServer('other', {timeoutMs: 1000})).rejects.toThrow('refresh identity changed');
      payload = {...scope, vm_id: 'vm-2', server_id: 'library'};
      await expect(vm.refreshMcpServer('library')).rejects.toThrow('refresh identity changed');
    } finally { hv.close(); }
  });
});

it('correlates plugin descriptors with creation defaults or the requested revision', async () => {
  const revision = {environment_id: environmentId, revision_id: requestId};
  let payload: unknown = {revision: null, plugins: []};
  await gateway((_request, reply) => reply.end(JSON.stringify(payload)), async (url, received) => {
    const hv = new Hypervisor(url, 'token');
    try {
      expect(await hv.environments.plugins()).toEqual(payload);
      expect(received.at(-1)?.url).toBe('/environments/plugins/list');
      await expect(hv.environments.plugins(revision)).rejects.toThrow('plugin revision identity changed');

      payload = {revision, plugins: []};
      expect(await hv.environments.plugins(revision, {timeoutMs: 1000})).toEqual(payload);
      expect(received.at(-1)?.url).toBe(`/environments/${environmentId}/plugins/list?revision_id=${requestId}`);
      await expect(hv.environments.plugins(null)).rejects.toThrow('plugin revision identity changed');

      payload = {revision: {...revision, revision_id: environmentId}, plugins: []};
      await expect(hv.environments.plugins(revision)).rejects.toThrow('revision identity changed');
    } finally { hv.close(); }
  });
});
