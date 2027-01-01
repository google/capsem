import { beforeEach, expect, it, vi } from 'vitest';
import { VmAction, VmLifecycleState, type VmSummary } from '@capsem/sdk';

const api = vi.hoisted(() => ({ getStatus: vi.fn(), stopVm: vi.fn(), startVm: vi.fn(), resumeVm: vi.fn(), suspendVm: vi.fn(), deleteVm: vi.fn(), forkVm: vi.fn(), saveVm: vi.fn() }));
vi.mock('../api', () => api);
const { vmStore } = await import('../stores/vms.svelte');
const { tabStore } = await import('../stores/tabs.svelte');

function session(status: VmLifecycleState, actions: VmAction[]): VmSummary {
  return { id: 'session-id', name: 'Workspace', status, available_actions: actions, can_resume: true, persistent: true };
}

beforeEach(() => {
  vi.resetAllMocks();
  vmStore.destroy();
  vmStore.vms = [];
  vmStore.error = null;
  vmStore.acting = false;
  vmStore.serviceStatus = 'running';
  api.getStatus.mockResolvedValue({ service: 'running', vms: [], resource_summary: null });
});

it('carries a catalog launch choice into the create dialog and clears it on close', () => {
  vmStore.openCreateModal('claude-code');
  expect(vmStore.showCreateModal).toBe(true);
  expect(vmStore.createImageName).toBe('claude-code');
  vmStore.closeCreateModal();
  expect(vmStore.createImageName).toBe('');
  vmStore.openCreateModal();
  expect(vmStore.createImageName).toBe('');
});

it('dispatches the currently advertised recovery operation', async () => {
  vmStore.vms = [session(VmLifecycleState.STOPPED, [VmAction.START])];
  await vmStore.resume('session-id');
  expect(api.startVm).toHaveBeenCalledWith('session-id');
  expect(api.resumeVm).not.toHaveBeenCalled();
  vi.clearAllMocks();
  vmStore.vms = [session(VmLifecycleState.SUSPENDED, [VmAction.RESUME])];
  await vmStore.resume('session-id');
  expect(api.resumeVm).toHaveBeenCalledWith('session-id');
  expect(api.startVm).not.toHaveBeenCalled();
});

it('rejects revoked operations before dispatching an API request', async () => {
  vmStore.vms = [session(VmLifecycleState.RUNNING, [])];
  for (const operation of [() => vmStore.stop('session-id'), () => vmStore.suspend('session-id'), () => vmStore.delete('session-id'), () => vmStore.fork('session-id', { name: 'fork' }), () => vmStore.resume('session-id')]) {
    await expect(operation()).rejects.toThrow('no longer available');
  }
  for (const operation of [api.stopVm, api.suspendVm, api.deleteVm, api.forkVm, api.startVm, api.resumeVm]) expect(operation).not.toHaveBeenCalled();
  expect(api.getStatus).not.toHaveBeenCalled();
  expect(vmStore.acting).toBe(false);
});

it('keeps a temporary session under the name it is given', async () => {
  vmStore.vms = [{ ...session(VmLifecycleState.RUNNING, [VmAction.FORK]), persistent: false }];
  api.saveVm.mockResolvedValue({ success: true, name: 'keeper' });
  await vmStore.save('session-id', 'keeper');
  expect(api.saveVm).toHaveBeenCalledWith('session-id', 'keeper');
  expect(api.getStatus).toHaveBeenCalled();
  vmStore.vms = [session(VmLifecycleState.STOPPED, [])];
  await expect(vmStore.save('session-id', 'keeper')).rejects.toThrow('no longer available');
});

it('leaves refused deletions and their original error intact', async () => {
  const vm = session(VmLifecycleState.RUNNING, [VmAction.DELETE]);
  vmStore.vms = [vm];
  const error = new Error('managed session cannot be deleted yet');
  api.deleteVm.mockRejectedValue(error);
  await expect(vmStore.delete(vm.id)).rejects.toBe(error);
  expect(vmStore.vms).toEqual([vm]);
  expect(vmStore.acting).toBe(false);
});

it('purges exactly broken sessions, including incompatible persistent sessions', async () => {
  const broken = [
    { ...session(VmLifecycleState.INCOMPATIBLE, [VmAction.DELETE]), id: 'legacy' },
    { ...session(VmLifecycleState.DEFUNCT, [VmAction.DELETE]), id: 'defunct' },
  ];
  const healthy = { ...session(VmLifecycleState.STOPPED, [VmAction.DELETE]), id: 'healthy', persistent: false };
  vmStore.vms = [...broken, healthy];
  api.getStatus.mockImplementation(async () => ({ service: 'running', vms: vmStore.vms }));
  expect(await vmStore.deleteBroken(['legacy', 'defunct', 'healthy', 'gone'])).toEqual(['legacy', 'defunct']);
  expect(api.deleteVm.mock.calls).toEqual([['legacy'], ['defunct']]);
  expect(vmStore.vms).toEqual([healthy]);
});

it('never purges a session that broke after the user was asked', async () => {
  const broken = ['asked', 'later'].map(id => ({ ...session(VmLifecycleState.DEFUNCT, [VmAction.DELETE]), id }));
  vmStore.vms = broken;
  api.getStatus.mockImplementation(async () => ({ service: 'running', vms: vmStore.vms }));
  expect(await vmStore.deleteBroken(['asked'])).toEqual(['asked']);
  expect(vmStore.vms.map(vm => vm.id)).toEqual(['later']);
});

it('reports a refused broken-session deletion without hiding the remaining sessions', async () => {
  vmStore.vms = [session(VmLifecycleState.INCOMPATIBLE, [VmAction.DELETE])];
  api.deleteVm.mockRejectedValue(new Error('credential retirement pending'));
  await expect(vmStore.deleteBroken(['session-id'])).rejects.toThrow('credential retirement pending');
  expect(vmStore.vms).toHaveLength(1);
});

it('revokes actions when the session vanishes or status becomes unavailable', async () => {
  for (const condition of ['missing', 'offline', 'failed-poll']) {
    vmStore.vms = condition === 'missing' ? [] : [session(VmLifecycleState.RUNNING, [VmAction.STOP])];
    vmStore.serviceStatus = condition === 'offline' ? 'offline' : 'running';
    vmStore.error = condition === 'failed-poll' ? 'status unavailable' : null;
    await expect(vmStore.stop('session-id')).rejects.toThrow('no longer available');
  }
  expect(api.stopVm).not.toHaveBeenCalled();
});

it('closes the tab of a session deleted outside the app, and no other', async () => {
  const lists = (vms: string[], service = 'running') =>
    api.getStatus.mockResolvedValue({ service, vms: vms.map(id => ({ ...session(VmLifecycleState.RUNNING, []), id })), resource_summary: null });
  const open = () => tabStore.tabs.map(tab => tab.vmId);
  tabStore.tabs = [];
  for (const id of ['deleted', 'kept', 'not-listed-yet']) tabStore.openVM(id, id, 'terminal');
  lists(['deleted', 'kept']);
  await vmStore.refresh();
  // A stopped or restarting service lists nothing; that deletes nothing.
  lists([], 'unavailable');
  await vmStore.refresh();
  await vmStore.refresh();
  lists(['kept']);
  await vmStore.refresh();
  expect(open()).toEqual(['deleted', 'kept', 'not-listed-yet']);
  await vmStore.refresh();
  expect(open()).toEqual(['kept', 'not-listed-yet']);
});

it('replaces the last tab with the dashboard when its session is deleted', () => {
  tabStore.tabs = [];
  tabStore.openVM('deleted', 'deleted', 'terminal');
  tabStore.closeSessions(new Set(['deleted']));
  expect(tabStore.tabs.map(tab => tab.view)).toEqual(['new-tab']);
  expect(tabStore.active).toBe(tabStore.tabs[0]);
});

it('never lets a slow older list bring back what a newer one no longer has', async () => {
  const kept = { ...session(VmLifecycleState.RUNNING, []), id: 'kept' };
  const deleted = session(VmLifecycleState.RUNNING, [VmAction.DELETE]);
  const list = (vms: VmSummary[]) => ({ service: 'running', vms, resource_summary: null });
  let answerSlowPoll!: (status: unknown) => void;
  api.getStatus.mockReturnValueOnce(new Promise(resolve => { answerSlowPoll = resolve; }));
  const slowPoll = vmStore.refresh();

  vmStore.vms = [deleted, kept];
  api.getStatus.mockResolvedValue(list([kept]));
  await vmStore.delete(deleted.id);
  expect(vmStore.vms).toEqual([kept]);

  answerSlowPoll(list([deleted, kept]));
  await slowPoll;
  expect(vmStore.vms).toEqual([kept]);
});

it('keeps a confirmed list when an older poll fails late', async () => {
  let failSlowPoll!: (error: Error) => void;
  api.getStatus.mockReturnValueOnce(new Promise((_, reject) => { failSlowPoll = reject; }));
  const slowPoll = vmStore.refresh();
  await vmStore.refresh();
  failSlowPoll(new Error('request timed out'));
  await slowPoll;
  expect(vmStore.error).toBeNull();
  // A failure that is the latest news still shows.
  api.getStatus.mockRejectedValue(new Error('gateway is gone'));
  await vmStore.refresh();
  expect(vmStore.error).toBe('gateway is gone');
});
