import { invoke } from '@tauri-apps/api/core';
import { tabStore } from './stores/tabs.svelte.ts';
import { vmStore } from './stores/vms.svelte.ts';

export interface DeepLink {
  connect?: string;
  action?: string;
}

/** What a link can ask of the session it opens. */
const TAB_ACTIONS = ['save', 'fork', 'stop', 'delete'] as const;
export type TabAction = (typeof TAB_ACTIONS)[number];

export function isTabAction(action: string): action is TabAction {
  return (TAB_ACTIONS as readonly string[]).includes(action);
}

/** Open the session a link names, and run its action once the tab listens. */
export function openDeepLink(link: DeepLink): void {
  if (!link.connect) {
    if (link.action === 'new') vmStore.openCreateModal();
    return;
  }
  const vm = vmStore.vms.find(v => v.id === link.connect);
  console.log('[app] deep-link: opening VM tab connect=%s vm=%s', link.connect, vm?.name ?? 'unknown');
  tabStore.openVM(link.connect, vm?.name ?? link.connect);
  if (!link.action) return;
  // Defer until the tab is mounted and Toolbar is listening.
  requestAnimationFrame(() =>
    window.dispatchEvent(new CustomEvent('capsem:tab-action', {
      detail: { vmId: link.connect, action: link.action },
    })),
  );
}

/** Open the links the desktop app kept until this page was ready for them. */
export async function openWaitingDeepLinks(): Promise<void> {
  if (!('__TAURI_INTERNALS__' in window)) return;
  try {
    for (const link of await invoke<DeepLink[]>('take_deep_links')) openDeepLink(link);
  } catch (error) {
    console.error('[app] could not read deep links:', error);
  }
}
