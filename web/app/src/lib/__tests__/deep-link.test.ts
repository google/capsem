import { readFileSync } from 'node:fs';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

// Mock api so store imports succeed.
vi.mock('../api', () => ({
  getStatus: vi.fn(async () => ({ service: 'running', gateway_version: '0.1', vm_count: 0, vms: [], resource_summary: null })),
  provisionVm: vi.fn(),
  getContainerStatus: vi.fn(async () => null),
}));

const { tabStore } = await import('../stores/tabs.svelte');
const { vmStore } = await import('../stores/vms.svelte');
const { isTabAction, openDeepLink, openWaitingDeepLinks } = await import('../deep-link');

describe('URL deep-linking', () => {
  const mockReplaceState = vi.fn();

  beforeEach(() => {
    mockReplaceState.mockClear();
    vi.stubGlobal('history', { replaceState: mockReplaceState });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  function simulateUrlParams(search: string) {
    const params = new URLSearchParams(search);
    const connectId = params.get('connect');

    if (connectId) {
      tabStore.openVM(connectId, connectId);
      history.replaceState(null, '', '/');
    }
  }

  it('?connect=abc123 opens VM terminal tab', () => {
    simulateUrlParams('?connect=abc123');

    const tab = tabStore.tabs.find(t => t.vmId === 'abc123');
    expect(tab).toBeDefined();
    expect(tab?.view).toBe('terminal');
    expect(mockReplaceState).toHaveBeenCalled();
  });

  it('no params does nothing', () => {
    simulateUrlParams('');

    expect(mockReplaceState).not.toHaveBeenCalled();
  });

  it('clears search params after handling', () => {
    simulateUrlParams('?connect=vm-x');
    expect(mockReplaceState).toHaveBeenCalledWith(null, '', '/');
  });
});

describe('links from the desktop app', () => {
  beforeEach(() => invoke.mockReset());
  afterEach(() => { vi.unstubAllGlobals(); });

  it('opens the session and runs its action once the tab listens', () => {
    const dispatchEvent = vi.fn();
    vi.stubGlobal('window', { dispatchEvent });
    vi.stubGlobal('requestAnimationFrame', (run: () => void) => run());
    openDeepLink({ connect: 'vm-deep', action: 'fork' });
    expect(tabStore.tabs.find(t => t.vmId === 'vm-deep')?.view).toBe('terminal');
    expect(dispatchEvent.mock.calls[0][0].detail).toEqual({ vmId: 'vm-deep', action: 'fork' });
  });

  it('opens the create dialog for a new session', () => {
    openDeepLink({ action: 'new' });
    expect(vmStore.showCreateModal).toBe(true);
    vmStore.closeCreateModal();
  });

  it('knows every action the tray sends to a session', () => {
    const tray = readFileSync(new URL('../../../../../crates/capsem-tray/src/main.rs', import.meta.url), 'utf8');
    const sent = [...tray.matchAll(/launch_ui_action\(id, "(\w+)"\)/g)].map(match => match[1]);
    expect(sent).toEqual(expect.arrayContaining(['save', 'fork']));
    expect(sent.filter(action => !isTabAction(action))).toEqual([]);
  });

  it('opens nothing without a session', () => {
    const before = tabStore.tabs.length;
    openDeepLink({ action: 'fork' });
    expect(tabStore.tabs.length).toBe(before);
  });

  it('asks the desktop app for links that arrived before the page', async () => {
    vi.stubGlobal('window', { __TAURI_INTERNALS__: {} });
    invoke.mockResolvedValue([{ connect: 'vm-early' }, { connect: 'vm-later' }]);
    await openWaitingDeepLinks();
    expect(invoke).toHaveBeenCalledWith('take_deep_links');
    expect(tabStore.tabs.some(t => t.vmId === 'vm-early')).toBe(true);
    expect(tabStore.tabs.some(t => t.vmId === 'vm-later')).toBe(true);
  });

  it('asks nobody in a browser', async () => {
    vi.stubGlobal('window', {});
    await openWaitingDeepLinks();
    expect(invoke).not.toHaveBeenCalled();
  });
});
