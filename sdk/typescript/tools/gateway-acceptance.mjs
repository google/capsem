import assert from 'node:assert/strict';
import process from 'node:process';

// Load the built package exports; source types also check this tool on a cold checkout.
const packageName = '@capsem/sdk';
/** @type {unknown} */
const built = await import(packageName);
const sdk = /** @type {typeof import('../src/index.js')} */ (built);
const {Hypervisor, VM, HttpError} = sdk;
const url = process.env.SDK_GATEWAY_URL, token = process.env.SDK_GATEWAY_TOKEN, id = process.env.SDK_VM_ID;
assert(url && token && id, 'SDK acceptance fixture must provide gateway credentials and VM ID');

const local = new Hypervisor();
try {assert((await local.list()).sandboxes.some(entry => entry.id === id));}
finally {local.close();}
process.stdout.write('SDK_LOCAL_DISCOVERY_OK\n');

const denied = new Hypervisor(url, 'incorrect-token');
try {await assert.rejects(denied.list(), error => error instanceof HttpError && error.status === 401);}
finally {denied.close();}

const hv = new Hypervisor(url, token);
const vm = new VM(url, token, {name: 'route-workspace'});
try {
  assert((await hv.info()).gateway_version.length > 0);
  assert(Array.isArray((await hv.debug.panics({limit: 2})).panics));
  assert.equal(typeof (await hv.debug.triage({since: '1h', limit: 2})).session, 'object');
  assert((await hv.list()).sandboxes.some(entry => entry.id === id));
  const files = await vm.files.list();
  assert.equal(vm.id, id);
  await assert.rejects(vm.mcps(), error => {
    if (!(error instanceof HttpError) || error.status !== 404) return false;
    const body = /** @type {unknown} */ (JSON.parse(error.body));
    return typeof body === 'object' && body !== null && 'vm_id' in body && body.vm_id === id;
  });
  assert(files.entries.some(entry => entry.name === 'created.txt'));
  for (const call of [() => vm.files.read('/root/created.txt'), () => vm.files.write('/root/refused.txt', new Uint8Array([1]))]) {
    await assert.rejects(call, error => error instanceof HttpError && error.status === 409
      && error.body.includes('running sandbox security ledger'));
  }
  assert(!(await vm.files.list()).entries.some(entry => entry.name === 'refused.txt'));
} finally {vm.close(); hv.close();}

const direct = new VM(url, token, {id});
try {assert.equal((await direct.info()).id, id);}
finally {direct.close();}
process.stdout.write('BRAAVOS_SDK_ACCEPTANCE_OK\n');
