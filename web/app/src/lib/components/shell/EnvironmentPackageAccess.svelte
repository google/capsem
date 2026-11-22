<script lang="ts">
  import { onDestroy } from 'svelte';
  import { getSettings } from '../../api';
  import { packageAccessDraft, packageRegistryOptions, stagePackageAccess, type PackageAccessChange, type PackageRegistryOption } from '../../models/environment-packages';
  import { sessionActionError } from '../../models/session-action-error';

  let { value = $bindable() }: { value: string } = $props();
  let options = $state<PackageRegistryOption[] | null>(null);
  let error = $state<string | null>(null);
  let reader: AbortController | null = null;
  let draft = $derived(packageAccessDraft(value));
  let selected = $derived(draft?.registries ?? []);
  let unknown = $derived([...new Set(selected)].filter(id => !options?.some(option => option.id === id)));

  async function load() {
    reader?.abort();
    const controller = new AbortController();
    reader = controller;
    error = null;
    try {
      const settings = await getSettings(controller.signal);
      if (!controller.signal.aborted) options = packageRegistryOptions(settings.tree);
    } catch (reason) {
      if (!controller.signal.aborted) error = sessionActionError(reason);
    }
  }

  function stage(change: PackageAccessChange) {
    value = stagePackageAccess(value, change);
  }

  onDestroy(() => reader?.abort());
</script>

<details class="rounded-lg border border-line-2" ontoggle={event => {
  if (event.currentTarget.open && !reader) void load();
}}>
  <summary class="cursor-pointer px-3 py-2 text-sm font-medium">Package access</summary>
  <div class="space-y-3 p-3 pt-0">
    {#if draft}
      <label class="flex items-center gap-2 text-sm font-medium">
        <input type="checkbox" checked={draft.allows_package_manager ?? false}
          onchange={event => stage({ enabled: event.currentTarget.checked })} /> Enable package registry reads
      </label>
      <p class="text-xs text-muted-foreground-1">Read access applies to the selected registry domains. Corporate rules still apply.</p>
      {#if options}
        {#each options as option (option.id)}
          <label class="flex items-start gap-2 rounded-md border border-line-2 p-2 text-sm">
            <input type="checkbox" class="mt-1" checked={selected.includes(option.id)} disabled={!draft.allows_package_manager}
              aria-label={option.name} onchange={event => stage({ registry: option.id, selected: event.currentTarget.checked })} />
            <span class="min-w-0">
              <span class="block font-medium">{option.name}</span>
              <span class="block break-words text-xs text-muted-foreground-1">{option.domains.join(', ')}</span>
            </span>
          </label>
        {:else}
          <p class="text-xs text-muted-foreground-1">No reviewed registries reported.</p>
        {/each}
      {:else if error}
        <p class="text-xs text-destructive-text" role="alert">{error}</p>
        <button type="button" class="text-xs text-primary hover:underline" onclick={load}>Retry registry definitions</button>
      {:else}
        <p role="status" class="text-xs text-muted-foreground-1">Loading registry definitions…</p>
      {/if}
      {#each unknown as registry (registry)}
        <div class="flex items-center justify-between gap-2 text-xs">
          <span class="break-all">Selected {registry}</span>
          <button type="button" class="rounded-md border border-line-2 px-2 py-1" aria-label={`Remove ${registry} from draft`}
            onclick={() => stage({ registry, selected: false })}>Remove</button>
        </div>
      {/each}
    {:else}
      <p class="text-xs text-destructive-text">Correct the package access JSON to edit it here.</p>
    {/if}
    <details class="rounded-md border border-line-2 p-2">
      <summary class="cursor-pointer text-xs font-medium">Package access (JSON)</summary>
      <textarea aria-label="Package access (JSON)" class="mt-2 w-full rounded-md border border-line-2 bg-background-1 p-2 font-mono text-sm"
        bind:value rows="4" spellcheck="false"></textarea>
    </details>
  </div>
</details>
