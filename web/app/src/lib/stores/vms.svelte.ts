// Reactive VM store. Polls GET /status at a configurable interval and exposes
// VM list + resource summary. Also provides lifecycle methods (stop, delete, etc.).

import * as api from '../api';
import { VmAction } from '@capsem/sdk';
import { tabStore } from './tabs.svelte';
import { canOpenSession, hasVmAction } from '../vm-actions';
import type { VmSummary, VmStatsSummary, ResourceSummary, ProvisionRequest, ForkRequest, ForkResponse } from '../types/gateway';

function assetStatusError(e: unknown): string {
  if (!(e instanceof Error)) return 'Asset status unavailable';
  const stripped = e.message.replace(/^API error \d+:\s*/, '').trim();
  return stripped || 'Asset status unavailable';
}

class VmStore {
  vms = $state<VmSummary[]>([]);
  resourceSummary = $state<ResourceSummary | null>(null);
  serviceStatus = $state<string>('unknown');
  acting = $state(false);
  polled = $state(false);
  showCreateModal = $state(false);
  createImageName = $state('');
  createFromEnvironment = $state(false);
  activeStatsId = $state<string | null>(null);
  activeStats = $state<VmStatsSummary | null>(null);

  get loading(): boolean {
    return !this.polled || this.acting;
  }
  error = $state<string | null>(null);

  #interval: ReturnType<typeof setInterval> | null = null;
  #statsGeneration = 0;
  /** Polls started, and the newest one whose answer is shown. */
  #started = 0;
  #shown = 0;
  /** Listed sessions, with how many polls in a row have not listed them. */
  #unlisted = new Map<string, number>();

  /** A slow poll can answer after a later one. Its older news is dropped, or a
   * deleted session would come back and a passed failure would be reported. */
  private supersedes(poll: number): boolean {
    if (poll < this.#shown) return false;
    this.#shown = poll;
    return true;
  }

  async refresh(): Promise<void> {
    const poll = ++this.#started;
    try {
      const status = await api.getStatus();
      if (!this.supersedes(poll)) return;
      const prevCount = this.vms.length;
      const prevService = this.serviceStatus;
      this.vms = status.vms;
      this.resourceSummary = status.resource_summary ?? null;
      this.serviceStatus = status.service;
      this.polled = true;
      this.error = null;
      if (status.service === 'running') this.closeTabsOfDeleted();
      // Only log state transitions, not every 2s poll.
      if (prevCount !== this.vms.length || prevService !== this.serviceStatus) {
        console.log('[vmStore] state change vms=%d service=%s', this.vms.length, this.serviceStatus);
      }
    } catch (e) {
      if (!this.supersedes(poll)) return;
      this.error = e instanceof Error ? e.message : 'Failed to fetch status';
      this.polled = true;
      console.error('[vmStore] refresh FAIL:', this.error);
    }
  }

  /** A session can be deleted from the tray, the CLI or by ending itself.
   * Only one that was listed counts, so a tab opened before its session shows
   * up stays, and it must be missing twice in case one list was too early. */
  private closeTabsOfDeleted(): void {
    const listed = new Set(this.vms.map(vm => vm.id));
    for (const id of listed) this.#unlisted.set(id, 0);
    const gone = new Set<string>();
    for (const [id, polls] of this.#unlisted) {
      if (listed.has(id)) continue;
      this.#unlisted.set(id, polls + 1);
      if (polls + 1 < 2) continue;
      this.#unlisted.delete(id);
      gone.add(id);
    }
    if (gone.size > 0) tabStore.closeSessions(gone);
  }

  async refreshActiveStats(id: string): Promise<void> {
    const generation = this.#statsGeneration;
    try {
      const stats = await api.getVmStatsSummary(id);
      if (generation !== this.#statsGeneration) return;
      this.activeStatsId = id;
      this.activeStats = stats;
    } catch {
      if (generation !== this.#statsGeneration) return;
      this.activeStatsId = id;
      this.activeStats = null;
    }
  }

  clearActiveStats(id: string): void {
    ++this.#statsGeneration;
    if (this.activeStatsId !== id) return;
    this.activeStatsId = null;
    this.activeStats = null;
  }

  /** Resolves when the first list has arrived or failed. */
  startPolling(intervalMs = 2000): Promise<void> {
    if (this.#interval) return Promise.resolve();
    console.log('[vmStore] startPolling(%dms)', intervalMs);
    const first = this.refresh();
    this.#interval = setInterval(() => {
      // Pause when tab is hidden
      if (typeof document !== 'undefined' && document.hidden) return;
      this.refresh();
    }, intervalMs);
    return first;
  }

  stopPolling(): void {
    if (this.#interval) {
      clearInterval(this.#interval);
      this.#interval = null;
    }
  }

  // -- Lifecycle actions --

  private requireAction(id: string, action: VmAction): VmSummary {
    if (this.acting) throw new Error('Another session action is already in progress');
    const vm = this.vms.find(vm => vm.id === id);
    if (this.serviceStatus !== 'running' || this.error || !vm || !hasVmAction(vm, action)) {
      throw new Error(`${action} is no longer available for ${vm?.name ?? id}`);
    }
    return vm;
  }

  async stop(id: string): Promise<void> {
    this.requireAction(id, VmAction.STOP);
    console.log('[vmStore] stop(%s)', id);
    this.acting = true;
    try {
      await api.stopVm(id);
      await this.refresh();
    } finally {
      this.acting = false;
    }
  }

  async suspend(id: string): Promise<void> {
    this.requireAction(id, VmAction.PAUSE);
    this.acting = true;
    try {
      await api.suspendVm(id);
      await this.refresh();
    } finally {
      this.acting = false;
    }
  }

  async delete(id: string): Promise<void> {
    this.requireAction(id, VmAction.DELETE);
    console.log('[vmStore] delete(%s)', id);
    this.acting = true;
    try {
      await api.deleteVm(id);
      // Optimistic removal -- don't wait for the service to clean up
      this.vms = this.vms.filter(v => v.id !== id);
      await this.refresh();
    } finally {
      this.acting = false;
    }
  }

  /** Of the sessions the user agreed to delete, those that are still broken. */
  async deleteBroken(agreed: string[]): Promise<string[]> {
    const ids = this.vms.filter(vm => agreed.includes(vm.id) && !canOpenSession(vm)).map(vm => vm.id);
    for (const id of ids) await this.delete(id);
    return ids;
  }

  async resume(id: string): Promise<void> {
    const vm = this.vms.find(vm => vm.id === id);
    const action = vm && hasVmAction(vm, VmAction.START) ? VmAction.START : VmAction.RESUME;
    this.requireAction(id, action);
    this.acting = true;
    try {
      if (action === VmAction.START) await api.startVm(id);
      else await api.resumeVm(id);
      await this.refresh();
    } finally {
      this.acting = false;
    }
  }

  async provision(opts: ProvisionRequest): Promise<{ id: string; name: string }> {
    console.log('[vmStore] provision(%o)', opts);
    let ready: boolean;
    try {
      ready = (await api.getAssetsStatus()).ready;
    } catch (e) {
      throw new Error(assetStatusError(e));
    }
    if (!ready) throw new Error('VM assets are not ready');
    this.acting = true;
    try {
      const result = await api.provisionVm(opts);
      await this.refresh();
      const vm = this.vms.find(v => v.id === result.id);
      return { id: result.id, name: vm?.name ?? result.id };
    } finally {
      this.acting = false;
    }
  }

  openCreateModal(imageName = ''): void {
    this.createImageName = imageName;
    this.createFromEnvironment = false;
    this.showCreateModal = true;
  }

  openEnvironmentCreateModal(): void {
    this.openCreateModal();
    this.createFromEnvironment = true;
  }

  closeCreateModal(): void {
    this.showCreateModal = false;
    this.createImageName = '';
    this.createFromEnvironment = false;
  }

  async fork(id: string, opts: ForkRequest): Promise<ForkResponse> {
    this.requireAction(id, VmAction.FORK);
    this.acting = true;
    try {
      const result = await api.forkVm(id, opts);
      await this.refresh();
      return result;
    } finally {
      this.acting = false;
    }
  }

  /** Keep a temporary session under `name`. Offered whenever a fork is. */
  async save(id: string, name: string): Promise<void> {
    this.requireAction(id, VmAction.FORK);
    this.acting = true;
    try {
      await api.saveVm(id, name);
      await this.refresh();
    } finally {
      this.acting = false;
    }
  }

  destroy(): void {
    this.stopPolling();
  }
}

export const vmStore = new VmStore();
