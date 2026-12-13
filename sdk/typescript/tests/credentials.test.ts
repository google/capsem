import {expect, it} from 'vitest';
import {Hypervisor, HttpError} from '../src/index.js';
import {gateway} from './gateway.js';

const binding = {origin: 'https://tickets.example', placement: {kind: 'header', name: 'authorization'}} as const;
const binding_id = '00000000-0000-4000-8000-000000000002';

it('lists binding metadata at the requested scope', async () => {
  const session = '00000000-0000-4000-8000-000000000001';
  const inventory = {bindings: [{binding_id, binding}]};
  await gateway((_request, reply) => reply.end(JSON.stringify(inventory)), async (url, received) => {
    const hv = new Hypervisor(url, 'gateway-token');
    try {
      expect(await hv.credentials.list()).toEqual(inventory);
      expect(await hv.credentials.listForVm(session)).toEqual(inventory);
      expect(received.map(request => [request.method, request.url])).toEqual([
        ['GET', '/credentials'], ['GET', `/vms/${session}/credentials`],
      ]);
    } finally { hv.close(); }
  });
});

it('injects exact file or memory requests and returns an opaque reference', async () => {
  const reference = `credential:http:${'a'.repeat(64)}`;
  for (const storage of ['file', 'memory'] as const) {
    await gateway((_request, reply) => reply.end(JSON.stringify({credential_ref: reference, storage, binding_id})), async (url, received) => {
      const hv = new Hypervisor(url, 'gateway-token');
      try {
        const response = await hv.credentials.inject(binding, 'private-test-key', {storage});
        expect(response).toEqual({credential_ref: reference, storage, binding_id});
        expect(received[0]?.method).toBe('POST');
        expect(received[0]?.url).toBe('/credentials/inject');
        expect(received[0]?.headers.authorization).toBe('Bearer gateway-token');
        expect(JSON.parse(received[0]?.body.toString() ?? '')).toEqual({binding, value: 'private-test-key', storage});
        expect(received).toHaveLength(1);
      } finally { hv.close(); }
    });
  }
});

it('does not replay refused credential injections', async () => {
  await gateway((_request, reply) => { reply.writeHead(503); reply.end('{"error":"credential handoff unavailable"}'); }, async (url, received) => {
    const hv = new Hypervisor(url, 'gateway-token');
    try {
      await expect(hv.credentials.inject(binding, 'private-test-key', {storage: 'memory'})).rejects.toBeInstanceOf(HttpError);
      expect(received).toHaveLength(1);
    } finally { hv.close(); }
  });
});

it('starts a scoped login and reads its state without passing the ticket back', async () => {
  const session = '00000000-0000-4000-8000-000000000001';
  const login_id = '00000000-0000-4000-8000-000000000003';
  const route = `/vms/${session}/credentials/login`;
  const started = {login_id, ticket: 'a'.repeat(64), expires_in_seconds: 300};
  const pending = {kind: 'pending', login_id};
  await gateway((request, reply) => reply.end(JSON.stringify(request.method === 'POST' ? started : pending)), async (url, received) => {
    const hv = new Hypervisor(url, 'gateway-token');
    try {
      expect(await hv.credentials.beginLogin(session, binding, {storage: 'memory'})).toEqual(started);
      expect(await hv.credentials.loginStatus(session)).toEqual(pending);
      expect(received.map(request => [request.method, request.url])).toEqual([['POST', route], ['GET', route]]);
      expect(JSON.parse(received[0]?.body.toString() ?? '')).toEqual({binding, storage: 'memory'});
      expect(received[1]?.body.length).toBe(0);
    } finally { hv.close(); }
  });
});
