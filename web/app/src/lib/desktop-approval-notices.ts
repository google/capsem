import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export type ApprovalTarget = {
  vmId: string;
  generation: string;
  askId: string;
};

function hasDesktopBridge() {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export function showDesktopApprovalNotice(target: ApprovalTarget, expiresAtUnixMs: number): void {
  if (!hasDesktopBridge()) return;
  void invoke('show_approval_notice', { notice: { target, expiresAtUnixMs } }).catch(() => {});
}

export function onDesktopApprovalReview(review: (target: ApprovalTarget) => void): () => void {
  if (!hasDesktopBridge()) return () => {};
  let listening = true;
  const registered = listen<ApprovalTarget>('capsem-approval-review', event => {
    if (listening) review(event.payload);
  }).catch(() => undefined);
  return () => {
    listening = false;
    void registered.then(unlisten => unlisten?.()).catch(() => {});
  };
}
