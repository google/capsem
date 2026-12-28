<script lang="ts">
  import { VmAction } from "@capsem/sdk";
  import { tabStore } from '../../stores/tabs.svelte.ts';
  import type { TabView } from '../../stores/tabs.svelte.ts';
  import { vmStore } from '../../stores/vms.svelte.ts';
  import { gatewayStore } from '../../stores/gateway.svelte.ts';
  import { developerStore } from '../../stores/developer.svelte';
  import Modal from './Modal.svelte';
  import BrowserRequest from './BrowserRequest.svelte';
  import CapsemUpdateNotice from './CapsemUpdateNotice.svelte';
  import Stop from 'phosphor-svelte/lib/Stop';
  import Trash from 'phosphor-svelte/lib/Trash';
  import GitFork from 'phosphor-svelte/lib/GitFork';
  import Play from 'phosphor-svelte/lib/Play';
  import DotsThreeVertical from 'phosphor-svelte/lib/DotsThreeVertical';
  import Info from 'phosphor-svelte/lib/Info';
  import GearSix from 'phosphor-svelte/lib/GearSix';
  import Pause from 'phosphor-svelte/lib/Pause';
  import Terminal from 'phosphor-svelte/lib/Terminal';
  import ChartBar from 'phosphor-svelte/lib/ChartBar';
  import FolderSimple from 'phosphor-svelte/lib/FolderSimple';
  import Plugs from 'phosphor-svelte/lib/Plugs';
  import Scroll from 'phosphor-svelte/lib/Scroll';
  import HardDrives from 'phosphor-svelte/lib/HardDrives';
  import AppWindow from 'phosphor-svelte/lib/AppWindow';
  import ArrowClockwise from 'phosphor-svelte/lib/ArrowClockwise';
  import { formatTokens, formatEstimatedCost, estimatedCostHelp } from '../../format';
  import { hasVmAction, startAction, startLabel } from '../../vm-actions';
  import { isTabAction, type TabAction } from '../../deep-link';
  import { sessionActionError } from '../../models/session-action-error';
  import { getContainerStatus, openUrl } from '../../api';
  import { defaultSessionView, hasOpenableSurface, surfaceMayAppear } from '../../models/surface';

  $effect(() => { tabStore.applyDeveloperMode(developerStore.enabled); });

  let active = $derived(tabStore.active);
  let isVM = $derived(active?.vmId != null);
  let menuOpen = $state(false);
  let busy = $derived(vmStore.acting);
  let activeVm = $derived(isVM && active?.vmId ? vmStore.vms.find(v => v.id === active!.vmId) : null);
  let activeStats = $derived(active?.vmId === vmStore.activeStatsId ? vmStore.activeStats : null);
  let activeTokenStats = $derived({
    input: activeStats?.total_input_tokens ?? 0,
    thinking: activeStats?.total_thinking_tokens ?? 0,
    output: activeStats?.total_output_tokens ?? 0,
  });

  $effect(() => {
    const id = active?.vmId;
    if (!id) return;
    void vmStore.refreshActiveStats(id);
    const interval = setInterval(() => {
      if (!document.hidden) void vmStore.refreshActiveStats(id);
    }, 2000);
    return () => {
      clearInterval(interval);
      vmStore.clearActiveStats(id);
    };
  });

  // The active session's app surface, once its workload runs and the service
  // has exposed it. Asked again only while one may still appear, and again
  // whenever the session's lifecycle changes.
  const SURFACE_RECHECK_MS = 3000;
  // A primitive, so the 2 s session poll re-runs the check only on a change.
  let activeVmStatus = $derived(activeVm?.status);
  $effect(() => {
    const id = active?.vmId;
    void activeVmStatus;
    if (!id) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const check = async () => {
      const status = await getContainerStatus(id).catch(() => null);
      if (stopped) return;
      if (defaultSessionView(status) === 'ui') {
        const tab = tabStore.tabs.find(tab => tab.vmId === id);
        if (tab) tab.surface = true;
      }
      if (!hasOpenableSurface(status) && surfaceMayAppear(status)) {
        timer = setTimeout(check, SURFACE_RECHECK_MS);
      }
    };
    void check();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  });

  let vmViewButtons: { view: TabView; label: string; icon: typeof Terminal }[] = $derived([
    ...(active?.surface ? [{ view: 'ui' as const, label: 'UI', icon: AppWindow }] : []),
    ...(!active?.surface || developerStore.enabled ? [{ view: 'terminal' as const, label: 'Terminal', icon: Terminal }] : []),
    { view: 'stats', label: 'Stats', icon: ChartBar },
    { view: 'files', label: 'Files', icon: FolderSimple },
    { view: 'mcps', label: 'MCP', icon: Plugs },
  ]);

  function switchView(view: TabView) {
    if (active) {
      tabStore.updateView(active.id, view);
    }
  }

  // --- Modal state ---
  type ModalKind = TabAction | null;
  let modalKind = $state<ModalKind>(null);
  let modalInput = $state('');
  let actionError = $state<string | null>(null);
  let modalVmId = $state<string | null>(null);
  let modalVmTitle = $state('');

  function openModal(kind: ModalKind) {
    menuOpen = false;
    if (kind === 'fork') {
      modalInput = `${active?.title ?? 'vm'}-fork`;
    } else if (kind === 'save') {
      modalInput = active?.title ?? '';
    }
    modalKind = kind;
    modalVmId = active?.vmId ?? null;
    modalVmTitle = active?.title ?? activeVm?.name ?? modalVmId ?? '';
  }

  // Deep-link actions from the tray dispatch a
  // `capsem:tab-action` event on window. Open the matching modal when the
  // target VM is the active tab.
  import { onMount, onDestroy } from 'svelte';

  function onTabAction(e: Event) {
    const detail = (e as CustomEvent).detail as { vmId?: string; action?: string };
    if (!detail?.vmId || !detail.action) return;
    if (active?.vmId !== detail.vmId) return;
    if (isTabAction(detail.action)) openModal(detail.action);
  }
  onMount(() => window.addEventListener('capsem:tab-action', onTabAction));
  onDestroy(() => window.removeEventListener('capsem:tab-action', onTabAction));

  async function openHelp() {
    menuOpen = false;
    try {
      await openUrl('https://docs.capsem.org/');
    } catch (error) {
      actionError = sessionActionError(error);
    }
  }

  function closeModal() {
    modalKind = null;
    modalInput = '';
    modalVmId = null;
    modalVmTitle = '';
  }

  async function handleModalConfirm() {
    if (!modalVmId) return;
    const id = modalVmId;
    const kind = modalKind;
    const name = modalInput.trim();
    closeModal();
    try {
      switch (kind) {
        case 'stop':
          await vmStore.stop(id);
          break;
        case 'delete': {
          const tab = tabStore.tabs.find(tab => tab.vmId === id);
          await vmStore.delete(id);
          if (tab) tabStore.close(tab.id);
          break;
        }
        case 'save':
          if (name) await vmStore.save(id, name);
          break;
        case 'fork': {
          if (!name) break;
          const result = await vmStore.fork(id, { name });
          tabStore.openVM(result.id, result.name);
          break;
        }
      }
      actionError = null;
    } catch (error) {
      actionError = sessionActionError(error);
    }
  }

  async function runAction(action: () => Promise<void>) {
    menuOpen = false;
    try {
      await action();
      actionError = null;
    } catch (error) {
      actionError = sessionActionError(error);
    }
  }
</script>

<div class="flex items-center gap-x-2 bg-layer border-b border-line-2 px-2 py-1">
  <BrowserRequest vmId={activeVm?.id} request={activeVm?.browser_request} />
  <!-- Left: menu + view switcher -->
  <div class="relative" data-menu>
    <button
      type="button"
      class="size-7 inline-flex items-center justify-center rounded-lg text-foreground/70 hover:text-foreground hover:bg-muted-hover"
      onclick={(e: MouseEvent) => { e.stopPropagation(); menuOpen = !menuOpen; }}
      aria-label="Menu"
      title="Menu"
    >
      <DotsThreeVertical size={16} weight="bold" />
    </button>

    {#if menuOpen}
      <button type="button" class="fixed inset-0 z-40 cursor-default border-none bg-transparent p-0 m-0" onclick={() => menuOpen = false} aria-label="Close menu"></button>
      <div class="absolute start-0 top-full mt-1 w-64 bg-dropdown border border-dropdown-border rounded-xl shadow-lg z-50">
        <div class="p-1">
          <!-- VM section -->
          {#if isVM}
            <button
              type="button"
              class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover"
              onclick={() => { if (active) tabStore.updateView(active.id, 'logs'); menuOpen = false; }}
            >
              <Scroll size={16} />
              <span>Session Logs</span>
            </button>
            {#if activeVm && hasVmAction(activeVm, VmAction.PAUSE)}
              <button
                type="button"
                class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover disabled:opacity-40 disabled:pointer-events-none"
                disabled={busy}
                onclick={() => { const id = active?.vmId; if (id) void runAction(() => vmStore.suspend(id)); }}
              >
                <Pause size={16} />
                <span>Pause</span>
              </button>
            {/if}
            {#if activeVm && hasVmAction(activeVm, VmAction.STOP)}
              <button
                type="button"
                class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover disabled:opacity-40 disabled:pointer-events-none"
                disabled={busy}
                onclick={() => openModal('stop')}
              >
                <Stop size={16} />
                <span>Stop</span>
              </button>
            {/if}
            {#if activeVm && hasVmAction(activeVm, startAction(activeVm))}
              <button
                type="button"
                class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover disabled:opacity-40 disabled:pointer-events-none"
                disabled={busy}
                title={startLabel(activeVm)}
                onclick={() => { const id = activeVm?.id; if (id) void runAction(() => vmStore.resume(id)); }}
              >
                <Play size={16} />
                <span>{startLabel(activeVm)}</span>
              </button>
            {/if}
            {#if activeVm && hasVmAction(activeVm, VmAction.FORK)}
              <button
                type="button"
                class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover disabled:opacity-40 disabled:pointer-events-none"
                disabled={busy}
                onclick={() => openModal('fork')}
              >
                <GitFork size={16} />
                <span>Fork</span>
              </button>
            {/if}
            {#if activeVm && hasVmAction(activeVm, VmAction.DELETE)}
              <button
                type="button"
                class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover disabled:opacity-40 disabled:pointer-events-none"
                disabled={busy}
                onclick={() => openModal('delete')}
              >
                <Trash size={16} />
                <span>Delete</span>
              </button>
            {/if}
            <div class="border-t border-dropdown-border my-1"></div>
          {/if}

          <!-- Service section -->
          <button
            type="button"
            class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover"
            onclick={() => { tabStore.openSingleton('logs', 'Service Logs'); menuOpen = false; }}
          >
            <HardDrives size={16} />
            <span>Service Logs</span>
          </button>
          <button
            type="button"
            class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover"
            onclick={() => { tabStore.openSingleton('settings', 'Settings'); menuOpen = false; }}
          >
            <GearSix size={16} />
            <span>Settings</span>
          </button>
          <button type="button"
            class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover"
            onclick={openHelp}>
            <Info size={16} />
            <span>Help</span>
          </button>
          <button
            type="button"
            class="w-full flex items-center gap-x-3 py-2 px-3 text-sm text-dropdown-item-foreground rounded-lg hover:bg-dropdown-item-hover"
            onclick={() => { tabStore.openSingleton('about', 'About Capsem'); menuOpen = false; }}
          >
            <Info size={16} />
            <span>About Capsem</span>
          </button>

          <!-- Status line -->
          <div class="border-t border-dropdown-border my-1"></div>
          <div class="flex items-center gap-x-2 px-3 py-1.5">
            <span class="size-1.5 rounded-full {gatewayStore.connected ? 'bg-primary' : gatewayStore.reachable ? 'bg-warning' : 'bg-destructive'}"></span>
            <span class="text-xs text-muted-foreground">
              {#if gatewayStore.connected}
                Gateway {gatewayStore.version ?? ''} -- {vmStore.serviceStatus === 'running' ? `${vmStore.vms.length} session${vmStore.vms.length !== 1 ? 's' : ''}` : vmStore.serviceStatus === 'unavailable' ? 'service down' : 'service unknown'}
              {:else if gatewayStore.reachable}
                Gateway {gatewayStore.version ?? ''} -- needs rebuild
              {:else}
                Offline
              {/if}
            </span>
          </div>
        </div>
      </div>
    {/if}
  </div>

  <!-- Left: view switcher -->
  {#if isVM}
    <div class="flex items-center bg-background-1 rounded-lg p-0.5">
      {#each vmViewButtons as btn}
        <button
          type="button"
          class="inline-flex items-center gap-x-1 px-2 py-1 text-xs rounded-md transition-colors
            {active?.view === btn.view
              ? 'bg-layer text-foreground shadow-sm'
              : 'text-muted-foreground-1 hover:text-foreground'}"
          onclick={() => switchView(btn.view)}
          aria-pressed={active?.view === btn.view}
          title={btn.label}
        >
          <btn.icon size={14} />
          <span class="hidden sm:inline">{btn.label}</span>
        </button>
      {/each}
    </div>
    {#if active?.view === 'ui' && developerStore.enabled}
      <select aria-label="Display profile" title="Auto uses RGB on this machine; Remote uses JPEG/WebP. Override for forwarded connections."
        class="rounded-md border border-line-2 bg-layer px-2 py-1 text-xs text-foreground"
        value={active.surfaceProfile ?? 'auto'}
        onchange={event => {
          const profile = event.currentTarget.value;
          if (active && (profile === 'auto' || profile === 'local' || profile === 'remote')) tabStore.setSurfaceProfile(active.id, profile);
        }}>
        <option value="auto">Auto</option>
        <option value="local">Local · RGB</option>
        <option value="remote">Remote · JPEG/WebP</option>
      </select>
      <button type="button" class="inline-flex items-center gap-x-1 px-2 py-1 text-xs rounded-md text-muted-foreground-1 hover:text-foreground"
        onclick={() => { if (active) tabStore.reloadSurface(active.id); }} title="Reconnect app" aria-label="Reconnect app">
        <ArrowClockwise size={14} />
      </button>
      <button type="button" class="px-2 py-1 text-xs rounded-md hover:text-foreground"
        class:bg-layer={active.surfaceDebug} class:text-primary={active.surfaceDebug}
        class:text-muted-foreground-1={!active.surfaceDebug}
        aria-pressed={Boolean(active.surfaceDebug)} aria-label="Display diagnostics"
        title="Display diagnostics" onclick={() => { if (active) tabStore.toggleSurfaceDebug(active.id); }}>
        Debug
      </button>
    {/if}
  {/if}

  <!-- Center: window name / shell title -->
  <div class="flex-1 min-w-0 text-center">
    {#if isVM && active?.subtitle}
      <span class="text-xs text-muted-foreground-1 truncate inline-block max-w-full">{active.subtitle}</span>
    {/if}
  </div>

  <CapsemUpdateNotice />

  <!-- Right: active-session stats -->
  <div class="flex items-center gap-x-3 text-[11px] text-muted-foreground-1 tabular-nums">
    {#if isVM && activeVm && activeStats}
      <span title="Tokens: input / thinking / output">{formatTokens(activeTokenStats.input)} in / {formatTokens(activeTokenStats.thinking)} think / {formatTokens(activeTokenStats.output)} out</span>
      <span title="Tool calls">{activeStats.total_tool_calls} calls</span>
      <span title={estimatedCostHelp}>{formatEstimatedCost(activeStats.total_estimated_cost, activeStats.cost_coverage)}</span>
    {/if}
  </div>
</div>

<!-- Modals -->
{#if actionError}
  <div role="alert" class="flex items-center gap-3 border-b border-destructive/20 bg-destructive/10 px-3 py-2 text-xs text-destructive">
    <p class="flex-1 break-words">{actionError}</p>
    <button type="button" aria-label="Dismiss session action error" onclick={() => actionError = null} class="rounded px-2 py-1 hover:bg-destructive/10">Dismiss</button>
  </div>
{/if}
<Modal
  open={modalKind === 'stop'}
  title="Stop session"
  confirmLabel="Stop"
  destructive
  onconfirm={handleModalConfirm}
  oncancel={closeModal}
>
  <p class="text-sm text-foreground">Stop session <strong>{modalVmTitle}</strong>?</p>
</Modal>

<Modal
  open={modalKind === 'delete'}
  title="Delete session"
  confirmLabel="Delete"
  destructive
  onconfirm={handleModalConfirm}
  oncancel={closeModal}
>
  <p class="text-sm text-foreground">Delete session <strong>{modalVmTitle}</strong>? This cannot be undone.</p>
</Modal>

<Modal
  open={modalKind === 'save'}
  title="Save session"
  confirmLabel="Save"
  onconfirm={handleModalConfirm}
  oncancel={closeModal}
>
  <label for="save-name" class="text-xs font-medium text-foreground block mb-1">Name</label>
  <input
    id="save-name"
    type="text"
    class="w-full py-2 px-3 text-sm rounded-lg border border-line-2 bg-layer text-foreground focus:outline-hidden focus:border-primary"
    bind:value={modalInput}
  />
</Modal>

<Modal
  open={modalKind === 'fork'}
  title="Fork session"
  confirmLabel="Fork"
  onconfirm={handleModalConfirm}
  oncancel={closeModal}
>
  <label for="fork-name" class="text-xs font-medium text-foreground block mb-1">Name</label>
  <input
    id="fork-name"
    type="text"
    class="w-full py-2 px-3 text-sm rounded-lg border border-line-2 bg-layer text-foreground focus:outline-hidden focus:border-primary"
    bind:value={modalInput}
  />
</Modal>
