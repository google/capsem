import { HttpError } from '@capsem/sdk';
import { Method, type Transport } from '@capsem/sdk/transport';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError, GATEWAY_REQUEST_BUDGET_MS, GatewaySdk } from '../gateway-sdk';

const connection = {
  url: () => 'http://127.0.0.1:19222',
  token: () => 'token',
  refreshToken: async () => false,
};

describe('GatewaySdk deadlines', () => {
  // Fork of a large VM or Apply Update take longer than the SDK's 30 s
  // default; the gateway itself waits 120 s for them. The UI must not give
  // up first while the operation keeps running.
  it('waits at least as long as the gateway does', async () => {
    let seen = 0;
    await new GatewaySdk(connection).call(async transport => {
      seen = transport.timeoutMs;
    });
    expect(GATEWAY_REQUEST_BUDGET_MS).toBeGreaterThanOrEqual(120_000);
    expect(seen).toBe(GATEWAY_REQUEST_BUDGET_MS);
  });

  it('reports a client deadline as an API error, not a bare DOMException', async () => {
    const call = new GatewaySdk(connection).call(async () => {
      throw new DOMException('The operation timed out.', 'TimeoutError');
    });
    await expect(call).rejects.toBeInstanceOf(ApiError);
    await expect(call).rejects.toMatchObject({ status: 504 });
    await expect(call).rejects.toThrow(/may still be running/);
  });

  it('passes other failures through unchanged', async () => {
    const failure = new DOMException('stopped', 'AbortError');
    await expect(new GatewaySdk(connection).call(async () => { throw failure; })).rejects.toBe(failure);
  });
});

describe('GatewaySdk transport', () => {
  const path = '/vms/list';
  const get = (transport: Transport) => transport.request(Method.GET, path);
  const itself = async (transport: Transport) => transport;

  afterEach(() => vi.unstubAllGlobals());

  /** A gateway that answers when told to, and gives up when the request is aborted. */
  function heldGateway() {
    let answer = () => {};
    vi.stubGlobal('fetch', vi.fn((_url: string, init: RequestInit) => new Promise<Response>((resolve, reject) => {
      answer = () => resolve(new Response('done'));
      init.signal?.addEventListener('abort', () => reject(init.signal?.reason));
    })));
    return { answer: () => answer() };
  }

  it('is shared by calls to the same gateway with the same token', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('done')));
    const sdk = new GatewaySdk(connection);
    const [first, second] = await Promise.all([sdk.call(itself), sdk.call(itself)]);
    expect(second).toBe(first);
    expect(await sdk.call(itself)).toBe(first);
    await expect(get(first)).resolves.toBeDefined();
  });

  it('stays open after a call fails', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('no', { status: 500 })));
    const sdk = new GatewaySdk(connection);
    const first = await sdk.call(itself);
    await expect(sdk.call(get)).rejects.toMatchObject({ status: 500 });
    expect(await sdk.call(itself)).toBe(first);
  });

  it.each(['url', 'token'] as const)('is replaced and closed when the %s changes', async changed => {
    const now = { url: 'http://127.0.0.1:19222', token: 'token' };
    const sdk = new GatewaySdk({ ...connection, url: () => now.url, token: () => now.token });
    const old = await sdk.call(itself);
    now[changed] = changed === 'url' ? 'http://127.0.0.1:19333' : 'fresh';
    expect(await sdk.call(itself)).not.toBe(old);
    await expect(get(old)).rejects.toThrow('SDK client is closed');
  });

  it.each([401, 429])('retries once with the refreshed token after %i', async status => {
    let token = 'stale';
    const sent: (string | null)[] = [];
    vi.stubGlobal('fetch', vi.fn(async (_url: string, init: RequestInit) => {
      sent.push(new Headers(init.headers).get('Authorization'));
      return new Response('', { status });
    }));
    const refreshToken = vi.fn(async () => { token = 'fresh'; return true; });
    const sdk = new GatewaySdk({ ...connection, token: () => token, refreshToken });
    await expect(sdk.call(get)).rejects.toMatchObject({ name: 'ApiError', status });
    expect(sent).toEqual(['Bearer stale', 'Bearer fresh']);
    expect(refreshToken).toHaveBeenCalledOnce();
  });

  it('lets a running call finish when another call refreshes the token', async () => {
    let token = 'stale';
    const gateway = heldGateway();
    const sdk = new GatewaySdk({
      ...connection, token: () => token, refreshToken: async () => { token = 'fresh'; return true; },
    });
    let old: Transport | undefined;
    const running = sdk.call(transport => { old = transport; return get(transport); });
    await sdk.call(async () => { if (token === 'stale') throw new HttpError(401, ''); });

    gateway.answer();
    expect(new TextDecoder().decode(await running)).toBe('done');
    await expect(get(old!)).rejects.toThrow('SDK client is closed');
  });

  it('is closed on release, after its running call', async () => {
    const gateway = heldGateway();
    const sdk = new GatewaySdk(connection);
    const old = await sdk.call(itself);
    const running = sdk.call(get);
    sdk.release();
    gateway.answer();
    await expect(running).resolves.toBeDefined();
    await expect(get(old)).rejects.toThrow('SDK client is closed');
    expect(await sdk.call(itself)).not.toBe(old);
  });
});
