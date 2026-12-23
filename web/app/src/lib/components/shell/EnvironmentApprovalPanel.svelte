<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import {
    CredentialStorage, RequestApplicationState, RequestDecision, RequestReviewAvailability, RequestState,
    type EnvironmentReviewContent, type RequestDetailResponse, type RequestSummary,
  } from '@capsem/sdk';
  import X from 'phosphor-svelte/lib/X';
  import { getEnvironmentRequest, injectCredential, resolveEnvironmentRequest } from '../../api';

  let { requests, names, changed, focus, onclose, onresolved }: {
    requests: RequestSummary[];
    names: Map<string, string | null | undefined>;
    changed: { id: string } | null;
    focus: { id: string } | null;
    onclose: () => void;
    onresolved: () => Promise<void>;
  } = $props();

  let dialog: HTMLDialogElement;
  let selected = $state<string | null>(null);
  let detail = $state<RequestDetailResponse | null>(null);
  let phase = $state<'loading' | 'resolving' | null>(null);
  let error = $state<string | null>(null);
  let reason = $state('');
  let credentialValue = $state('');
  let readEpoch = 0;

  let pending = $derived(detail?.summary.decision === RequestState.PENDING
    && requests.some(request => request.request_id === detail?.summary.request_id));
  let reviewable = $derived(pending
    && detail?.proposed.availability === RequestReviewAvailability.COMPLETE
    && detail?.base?.availability === RequestReviewAvailability.COMPLETE);
  let canApprove = $derived(reviewable && (!detail?.credential_registration || credentialValue.length > 0));
  type Specification = NonNullable<EnvironmentReviewContent['specification']>;
  const labels: Record<keyof Specification, string> = {
    name: 'Name', description: 'Description', image: 'Image', startup: 'Startup',
    variables: 'Environment variables', secrets: 'Secret bindings', repositories: 'Repositories',
    packages: 'Package access', skills: 'Skills', access: 'Access rules', detection: 'Detection rules',
    mcps: 'MCP servers and permissions', plugins: 'Plugins',
  };
  let changes = $derived.by(() => {
    const base = detail?.base?.specification;
    const proposed = detail?.proposed.specification;
    if (!base || !proposed) return [];
    return (Object.keys(labels) as (keyof Specification)[]).flatMap(field => {
      const before = display(base[field], field);
      const after = display(proposed[field], field);
      return before === after ? [] : [{ label: labels[field], before, after }];
    });
  });

  function display(value: Specification[keyof Specification], field: keyof Specification): string {
    if (value == null) return '—';
    if (field === 'startup' && typeof value === 'object' && 'script' in value && 'timeout_seconds' in value) {
      return `Timeout ${value.timeout_seconds} s\n\n${value.script}`;
    }
    return typeof value === 'string' ? value : JSON.stringify(value, null, 2);
  }

  function requester(request: RequestSummary): string {
    const id = request.requester?.session_id;
    return id ? names.get(id) ?? id : request.actor;
  }

  async function select(id: string) {
    const epoch = ++readEpoch;
    selected = id;
    detail = null;
    phase = 'loading';
    error = null;
    reason = '';
    credentialValue = '';
    try {
      const result = await getEnvironmentRequest(id);
      if (result.summary.request_id !== id) throw new Error('The gateway returned a different request');
      if (epoch === readEpoch) detail = result;
    } catch {
      if (epoch === readEpoch) error = 'The selected request could not be loaded.';
    } finally {
      if (epoch === readEpoch) phase = null;
    }
  }

  $effect(() => {
    const update = changed;
    if (update) untrack(() => {
      if (update.id === selected && phase !== 'resolving') void select(update.id);
    });
  });

  $effect(() => {
    const target = focus;
    if (target) untrack(() => {
      if (target.id !== selected && phase !== 'resolving') void select(target.id);
    });
  });

  async function decide(decision: RequestDecision) {
    const current = detail;
    if (!current || phase || !reason.trim() || !pending) return;
    if (decision === RequestDecision.APPROVE && !canApprove) return;
    const epoch = readEpoch;
    phase = 'resolving';
    error = null;
    try {
      const id = current.summary.request_id;
      const registration = current.credential_registration;
      if (decision === RequestDecision.APPROVE && registration) {
        const saving = injectCredential(
          registration.binding, credentialValue, CredentialStorage.FILE, registration.binding_id,
        );
        credentialValue = '';
        const registered = await saving;
        if (registered.binding_id !== registration.binding_id) throw new Error('The gateway returned a different binding');
      }
      const result = await resolveEnvironmentRequest(id, {
        decision, observed_revision: current.observed_revision, reason: reason.trim(),
      });
      if (result.request_id !== id) throw new Error('The gateway returned a different resolution');
      if (epoch === readEpoch) {
        detail = {
          ...current,
          summary: { ...current.summary, decision: result.decision, application: result.application, result: result.result },
        };
        error = result.application_error ?? null;
      }
      await onresolved();
    } catch {
      if (epoch === readEpoch) error = 'The decision could not be confirmed. Reload the request to check its outcome.';
    } finally {
      if (epoch === readEpoch) phase = null;
    }
  }

  onMount(() => {
    dialog.showModal();
    if (!focus && requests.length === 1) void select(requests[0].request_id);
    return () => { readEpoch++; };
  });
</script>

<dialog bind:this={dialog} {onclose} aria-labelledby="environment-approval-title"
  class="fixed inset-y-0 end-0 start-auto m-0 h-dvh max-h-none w-full max-w-2xl overflow-y-auto border-s border-overlay-border bg-overlay p-0 text-foreground shadow-xl backdrop:bg-overlay/70">
  <header class="flex items-center justify-between gap-3 border-b border-overlay-border p-4">
    <h2 id="environment-approval-title" class="text-lg font-medium">Environment approvals</h2>
    <button type="button" aria-label="Close environment approvals" class="rounded-lg p-2 hover:bg-muted-hover" onclick={() => dialog.close()}><X size={18} /></button>
  </header>

  <div class="space-y-4 p-5 text-sm">
    {#if !selected || requests.some(item => item.request_id !== selected)}
      <div class="flex flex-wrap gap-2">
        {#each requests as item (item.request_id)}
          <button type="button" aria-pressed={selected === item.request_id}
            disabled={phase === 'resolving'} class="rounded-lg border border-line-2 px-3 py-2 hover:bg-muted-hover"
            title={item.reason} onclick={() => select(item.request_id)}>{requester(item)}
            <span class="block max-w-xs truncate text-left text-xs text-muted-foreground-1">{item.reason}</span>
          </button>
        {:else}
          <p>No pending environment changes.</p>
        {/each}
      </div>
    {/if}
    {#if phase === 'loading'}<p role="status">Loading review…</p>{/if}
    {#if error}<p role="alert" class="text-destructive-text">{error}</p>{/if}
    {#if error && selected}
      <button type="button" class="text-primary hover:underline" onclick={() => selected && select(selected)}>Reload request</button>
    {/if}
    {#if detail}
      <div class="space-y-1">
        <h3 class="font-medium">{requester(detail.summary)}</h3>
        <p class="whitespace-pre-wrap break-words">{detail.summary.reason}</p>
        <p class="text-xs text-muted-foreground-1">Expires {new Date(detail.summary.expires_at_unix_ms).toLocaleString()}</p>
      </div>
      <div role="group" aria-label="Approval scope">
        <dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs">
          <dt class="text-muted-foreground-1">Request ID</dt>
          <dd class="break-all font-mono">{detail.summary.request_id}</dd>
          {#if detail.summary.requester}
            <dt class="text-muted-foreground-1">Target VM ID</dt>
            <dd class="break-all font-mono">{detail.summary.requester.session_id}</dd>
            <dt class="text-muted-foreground-1">VM generation</dt>
            <dd class="break-all font-mono">{detail.summary.requester.generation}</dd>
          {/if}
          {#if detail.summary.base}
            <dt class="text-muted-foreground-1">Base environment</dt>
            <dd class="break-all font-mono">{detail.summary.base.environment_id}</dd>
            <dt class="text-muted-foreground-1">Base revision</dt>
            <dd class="break-all font-mono">{detail.summary.base.revision_id}</dd>
          {/if}
          {#if detail.summary.result}
            <dt class="text-muted-foreground-1">Result environment</dt>
            <dd class="break-all font-mono">{detail.summary.result.environment_id}</dd>
            <dt class="text-muted-foreground-1">Result revision</dt>
            <dd class="break-all font-mono">{detail.summary.result.revision_id}</dd>
          {/if}
        </dl>
      </div>
      {#if pending}
        <p>Approval creates a fork for this VM.</p>
        {#if detail.restart_required === true}
          <p>Approved access changes apply live. Workload changes take effect on the VM’s next start.</p>
        {:else if detail.restart_required === false}
          <p>The VM can stay running while the change takes effect.</p>
        {:else}
          <p>Restart requirements are unavailable for this VM generation.</p>
        {/if}
      {:else if detail.summary.decision === RequestState.PENDING}
        <p role="status">This request is no longer in the pending queue.</p>
      {:else}
        <p role="status" class="capitalize">Decision {detail.summary.decision}
          {#if detail.summary.decision === RequestState.APPROVED} · Application {detail.summary.application}{/if}
        </p>
        {#if detail.summary.application === RequestApplicationState.PENDING && detail.summary.result}
          <p>Use the VM’s environment details to check whether a restart is pending.</p>
        {/if}
      {/if}
      {#if detail.base?.availability !== RequestReviewAvailability.COMPLETE || detail.proposed.availability !== RequestReviewAvailability.COMPLETE}
        <p class="text-muted-foreground-1">The complete review content is unavailable.</p>
      {:else}
        <section aria-label="Changed configuration" class="space-y-3">
          {#each changes as change (change.label)}
            <section class="space-y-2">
              <h4 class="font-medium">{change.label}</h4>
              <div class="grid gap-3 md:grid-cols-2">
                <div class="min-w-0 space-y-1">
                  <span class="text-xs text-muted-foreground-1">Base</span>
                  <pre class="max-h-[36vh] overflow-auto rounded-lg border border-card-line bg-card p-3 text-xs">{change.before}</pre>
                </div>
                <div class="min-w-0 space-y-1">
                  <span class="text-xs text-muted-foreground-1">Proposed</span>
                  <pre class="max-h-[36vh] overflow-auto rounded-lg border border-card-line bg-card p-3 text-xs">{change.after}</pre>
                </div>
              </div>
            </section>
          {:else}
            <p>No settings differ from the base revision.</p>
          {/each}
        </section>
      {/if}
      <details class="rounded-lg border border-card-line p-3">
        <summary class="cursor-pointer font-medium">Full revisions</summary>
        <div class="mt-3 grid gap-3 md:grid-cols-2">
          {#each [{ label: 'Base revision', value: detail.base }, { label: 'Proposed revision', value: detail.proposed }] as { label, value } (label)}
            <section class="min-w-0 space-y-2">
              <h4 class="font-medium">{label}</h4>
              {#if value?.specification}
                <pre class="max-h-[48vh] overflow-auto rounded-lg border border-card-line bg-card p-3 text-xs">{JSON.stringify(value.specification, null, 2)}</pre>
              {:else}
                <p>Review content is unavailable.</p>
              {/if}
            </section>
          {/each}
        </div>
      </details>
      {#if pending}
        {#if detail.credential_registration}
          {@const binding = detail.credential_registration.binding}
          <label class="block space-y-1">
            <span class="font-medium">Credential for {binding.origin}</span>
            <span class="block text-xs text-muted-foreground-1">
              {binding.placement.kind === 'header' ? 'Header' : 'Query parameter'} <code>{binding.placement.name}</code>
            </span>
            <input type="password" autocomplete="new-password" bind:value={credentialValue} maxlength={4096}
              disabled={phase !== null} class="w-full rounded-lg border border-line-2 bg-layer px-3 py-2 focus:border-primary" />
          </label>
        {/if}
        <label class="block space-y-1">
          <span class="font-medium">Decision reason</span>
          <textarea bind:value={reason} rows={2} maxlength={4096} disabled={phase !== null}
            class="w-full rounded-lg border border-line-2 bg-layer px-3 py-2 focus:border-primary"></textarea>
        </label>
        <div class="flex flex-wrap gap-2">
          <button type="button" class="rounded-lg bg-primary px-3 py-2 text-primary-foreground disabled:opacity-50"
            disabled={!canApprove || phase !== null || !reason.trim()} onclick={() => decide(RequestDecision.APPROVE)}>Approve fork</button>
          <button type="button" class="rounded-lg border border-line-2 px-3 py-2 hover:bg-muted-hover disabled:opacity-50"
            disabled={phase !== null || !reason.trim()} onclick={() => decide(RequestDecision.DENY)}>Deny</button>
        </div>
      {/if}
    {/if}
  </div>
</dialog>
