import {expect, it} from 'vitest';
import {
  CREATE_READY_SECS,
  EXEC_TIMEOUT_CEILING_SECS,
  GATEWAY_REQUEST_BUDGET_SECS,
  MAX_REQUEST_BODY_BYTES,
  commandDeadlineMs,
  createDeadlineMs,
} from '../src/execution.js';
import {Hypervisor, VM} from '../src/index.js';
import {FacadeGateway} from './facade-gateway.js';
import {gateway} from './gateway.js';

const retained = {
  id: 'vm-0', running: false, generation: '00000000-0000-4000-8000-000000000003',
  environment: {
    environment_id: '00000000-0000-4000-8000-000000000001',
    revision_id: '00000000-0000-4000-8000-000000000002',
  },
};

// Exec and run answer only when the command ends (service default: one hour).
// A 30 s client deadline gave up while the command kept running, and a
// retrying agent started it a second time.
it.each([
  [30_000, undefined, (3600 + 120) * 1000],
  [30_000, 600, (600 + 120) * 1000],
  [5_000_000, 10, 5_000_000],
])('deadline for default %i ms and timeout_secs %s is %i ms', (fallback, timeoutSecs, expected) => {
  expect(commandDeadlineMs(fallback, timeoutSecs)).toBe(expected);
  expect(EXEC_TIMEOUT_CEILING_SECS).toBe(3600);
  expect(GATEWAY_REQUEST_BUDGET_SECS).toBe(120);
  expect(CREATE_READY_SECS).toBe(110);
  expect(MAX_REQUEST_BODY_BYTES).toBe(10 * 1024 * 1024);
});

it.each([[30_000, 830_000], [900_000, 900_000]])('create deadline preserves readiness and a larger default: %i', (fallback, expected) => {
  expect(createDeadlineMs(fallback)).toBe(expected);
});

function delayed(state: FacadeGateway, paths: string[]): Parameters<typeof gateway>[0] {
  return (request, response) => {
    const wait = paths.includes(new URL(request.url, 'http://localhost').pathname) ? 300 : 0;
    setTimeout(() => {state.handle(request, response);}, wait);
  };
}

it('lets exec and run outlive the default deadline without replaying them', async () => {
  const state = new FacadeGateway();
  await gateway(delayed(state, ['/vms/vm-0/exec', '/run']), async (url, received) => {
    const vm = new VM(url, 'secret', {id: 'vm-0'}, {timeoutMs: 50});
    const hv = new Hypervisor(url, 'secret', {timeoutMs: 50});
    try {
      await vm.exec('slow build', {timeout_secs: 600});
      await hv.run('slow build');
      expect(received.map(request => request.url)).toEqual(['/vms/vm-0/exec', '/run']);
    } finally {vm.close(); hv.close();}
  });
});

it('keeps the default deadline for ordinary calls and honours an explicit one', async () => {
  const state = new FacadeGateway();
  await gateway(delayed(state, ['/vms/vm-0/info', '/vms/vm-0/exec']), async (url, received) => {
    const vm = new VM(url, 'secret', {id: 'vm-0'}, {timeoutMs: 50});
    try {
      await expect(vm.info()).rejects.toMatchObject({name: 'TimeoutError'});
      await expect(vm.exec('bounded', {timeoutMs: 50})).rejects.toMatchObject({name: 'TimeoutError'});
      expect(received).toHaveLength(2);
    } finally {vm.close();}
  });
});

// Saving a busy sandbox takes up to 50 s. Giving up at 30 s reported a failure
// while the sandbox was still stopping.
it.each(['stop', 'pause', 'delete', 'fork'] as const)('lets %s finish past the transport default without replay', async operation => {
  const state = new FacadeGateway();
  state.vmReadiness.set('vm-0', {selection: retained, startup_timeout_seconds: 0});
  const path = `/vms/vm-0/${operation}`;
  await gateway(delayed(state, [path]), async (url, received) => {
    const vm = new VM(url, 'secret', {id: 'vm-0'}, {timeoutMs: 50});
    const call = (timeoutMs?: number) => operation === 'fork' ? vm.fork('copy', {timeoutMs}) : vm[operation]({timeoutMs});
    try {
      await call();
      expect(received.filter(request => request.url === path)).toHaveLength(1);
      await expect(call(50)).rejects.toMatchObject({name: 'TimeoutError'});
    } finally {vm.close();}
  });
});

it('lets workload creation finish past the transport default without replay', async () => {
  const state = new FacadeGateway();
  await gateway(delayed(state, ['/vms/create']), async (url, received) => {
    const hv = new Hypervisor(url, 'secret', {timeoutMs: 50});
    try {
      const vm = await hv.create({image: 'registry.example/code:latest'});
      expect(vm.id).toBe('vm-0');
      expect(received.map(request => [request.method, request.url])).toEqual([['POST', '/vms/create']]);
      expect(received[0]?.headers.authorization).toBe('Bearer secret');
      vm.close();
    } finally {hv.close();}
  });
});

it('honours explicit creation deadlines and cancellation without replay', async () => {
  const state = new FacadeGateway();
  await gateway(delayed(state, ['/vms/create']), async (url, received) => {
    const hv = new Hypervisor(url, 'secret');
    try {
      await expect(hv.create({image: 'registry.example/code:latest', timeoutMs: 50}))
        .rejects.toMatchObject({name: 'TimeoutError'});
      await expect(hv.create({image: 'registry.example/code:latest', signal: AbortSignal.abort()}))
        .rejects.toMatchObject({name: 'AbortError'});
      expect(received.map(request => [request.method, request.url])).toEqual([['POST', '/vms/create']]);
    } finally {hv.close();}
  });
});

it.each(['start', 'resume'] as const)('lets %s cover workload readiness without replay', async operation => {
  const state = new FacadeGateway();
  state.vmReadiness.set('vm-0', {selection: retained, startup_timeout_seconds: 600});
  const path = `/vms/vm-0/${operation}`;
  await gateway(delayed(state, [path]), async (url, received) => {
    const vm = new VM(url, 'secret', {id: 'vm-0'}, {timeoutMs: 50});
    try {
      await vm[operation]();
      expect(received.map(request => [request.method, request.url]))
        .toEqual([['GET', '/vms/vm-0/readiness?intent=start'], ['POST', path]]);
      expect(received[0]?.body).toHaveLength(0);
      expect(JSON.parse(received[1]?.body.toString() ?? '')).toEqual({expected: retained});
      expect(received[0]?.headers.authorization).toBe('Bearer secret');
    } finally {vm.close();}
  });
});

it.each(['start', 'resume'] as const)('keeps explicit deadlines and cancellation for %s', async operation => {
  const state = new FacadeGateway();
  const path = `/vms/vm-0/${operation}`;
  await gateway(delayed(state, [path]), async (url, received) => {
    const vm = new VM(url, 'secret', {id: 'vm-0'});
    try {
      await expect(vm[operation]({timeoutMs: 50})).rejects.toMatchObject({name: 'TimeoutError'});
      await expect(vm[operation]({signal: AbortSignal.abort()})).rejects.toMatchObject({name: 'AbortError'});
      await vm.info();
      expect(received.map(request => [request.method, request.url]))
        .toEqual([['GET', '/vms/vm-0/readiness?intent=start'], ['POST', path], ['GET', '/vms/vm-0/info']]);
    } finally {vm.close();}
  });
});

it('refuses a different lifecycle target before sending the mutation', async () => {
  const state = new FacadeGateway();
  state.vmReadiness.set('vm-0', {selection: {...retained, id: 'other-vm'}, startup_timeout_seconds: 600});
  await gateway((request, response) => state.handle(request, response), async (url, received) => {
    const vm = new VM(url, 'secret', {id: 'vm-0'});
    try {
      await expect(vm.resume()).rejects.toThrow('Lifecycle readiness targets a different VM');
      expect(received.map(request => request.url)).toEqual(['/vms/vm-0/readiness?intent=start']);
    } finally {vm.close();}
  });
});

const nil = '00000000-0000-0000-0000-000000000000';

it.each([
  ['running without a generation', {running: true, generation: null}, 0],
  ['a nil generation', {generation: nil}, 0],
  ['a malformed generation', {generation: 'not-a-uuid'}, 0],
  ['a non-canonical generation', {generation: '{00000000-0000-4000-8000-000000000003}'}, 0],
  ['a nil environment', {environment: {...retained.environment, environment_id: nil}}, 0],
  ['a floating revision', {environment: {...retained.environment, revision_id: 'latest'}}, 0],
  ['an unbounded startup', {}, 2 ** 32],
])('never starts a VM from a readiness answer with %s', async (_reason, selection, seconds) => {
  const state = new FacadeGateway();
  state.vmReadiness.set('vm-0', {selection: {...retained, ...selection}, startup_timeout_seconds: seconds});
  await gateway((request, response) => state.handle(request, response), async (url, received) => {
    const vm = new VM(url, 'secret', {id: 'vm-0'});
    try {
      await expect(vm.start()).rejects.toThrow();
      await expect(vm.resume()).rejects.toThrow();
      expect(received.map(request => request.url)).toEqual(Array(2).fill('/vms/vm-0/readiness?intent=start'));
    } finally {vm.close();}
  });
});

it.each([0, 600, 2 ** 32 - 1])('creation includes the exact approved %i seconds without timer truncation', seconds => {
  expect(createDeadlineMs(30_000, seconds)).toBe((830 + seconds) * 1000);
  expect(createDeadlineMs(10_000_000_000_000, seconds)).toBe(10_000_000_000_000);
  expect(createDeadlineMs(30_000, seconds, true)).toBe((1730 + seconds) * 1000);
  expect(createDeadlineMs(10_000_000_000_000, seconds, true)).toBe(10_000_000_000_000);
});
