<script lang="ts">
  import { onDestroy } from 'svelte';
  import type { EnvironmentCatalogPin, EnvironmentRevisionReference, EnvironmentRuleListResponse } from '@capsem/sdk';
  import { listEnvironmentRules } from '../../api';
  import { environmentSectionKeys, environmentSections, type EnvironmentFields } from '../../models/environment-editor';
  import type { SavedRepository } from '../../models/environment-repositories';
  import { sessionActionError } from '../../models/session-action-error';
  import EnvironmentCatalogBrowser from './EnvironmentCatalogBrowser.svelte';
  import EnvironmentCustomRules from './EnvironmentCustomRules.svelte';
  import EnvironmentInlineMcpServers from './EnvironmentInlineMcpServers.svelte';
  import EnvironmentMcpPermissions from './EnvironmentMcpPermissions.svelte';
  import EnvironmentPackageAccess from './EnvironmentPackageAccess.svelte';
  import EnvironmentPluginFields from './EnvironmentPluginFields.svelte';
  import EnvironmentRepositories from './EnvironmentRepositories.svelte';
  import EnvironmentRuleView from './EnvironmentRuleView.svelte';
  import EnvironmentVariables from './EnvironmentVariables.svelte';
  let { fields = $bindable(), pin, imageVersion, reference, savedMcpPins, savedRulePins, savedRepositories }: {
    fields: EnvironmentFields;
    pin?: string;
    imageVersion?: string;
    reference: EnvironmentRevisionReference | null;
    savedMcpPins?: EnvironmentCatalogPin[];
    savedRulePins?: Partial<Record<'access' | 'detection', EnvironmentCatalogPin[]>>;
    savedRepositories?: SavedRepository[];
  } = $props();
  const id = $props.id();
  const input = 'w-full rounded-lg border border-line-2 bg-background-1 px-3 py-2 text-sm text-foreground outline-hidden focus:border-primary';
  let effectiveRules = $state<EnvironmentRuleListResponse | null>(null);
  let rulesError = $state<string | null>(null);
  let rulesLoading = $state(false);
  let rulesReader: AbortController | null = null;

  async function loadRules() {
    if (!reference || rulesLoading) return;
    const controller = new AbortController();
    rulesReader = controller;
    rulesLoading = true;
    rulesError = null;
    try {
      const result = await listEnvironmentRules(reference, controller.signal);
      if (!controller.signal.aborted) effectiveRules = result;
    } catch (error) {
      if (!controller.signal.aborted) rulesError = sessionActionError(error);
    } finally {
      if (!controller.signal.aborted) rulesLoading = false;
    }
  }

  onDestroy(() => rulesReader?.abort());
</script>

<div class="space-y-4">
  <div class="space-y-1">
    <label for={`${id}-name`} class="text-sm font-medium">Environment name</label>
    <input id={`${id}-name`} class={input} bind:value={fields.name} maxlength="64" autocomplete="off" />
  </div>
  <div class="space-y-1">
    <label for={`${id}-description`} class="text-sm font-medium">Description</label>
    <textarea id={`${id}-description`} class={input} bind:value={fields.description} rows="2"></textarea>
  </div>
  <div class="grid gap-3 sm:grid-cols-[minmax(0,1fr)_8rem]">
    <div class="space-y-1">
      <label for={`${id}-image`} class="text-sm font-medium">Image reference</label>
      <input id={`${id}-image`} class={input} bind:value={fields.image} placeholder="Plain VM" autocomplete="off" />
    </div>
    <div class="space-y-1">
      <label for={`${id}-policy`} class="text-sm font-medium">Image updates</label>
      <select id={`${id}-policy`} class={input} bind:value={fields.imageUpdates} disabled={!fields.image.trim()}>
        <option value="manual">Manual</option>
        <option value="pinned">Pinned</option>
        <option value="ask">Ask</option>
        <option value="auto">Automatic</option>
      </select>
    </div>
    {#if fields.imageUpdates === 'auto' && fields.image.trim()}
      <div class="space-y-1">
        <label for={`${id}-image-update-repository`} class="text-sm font-medium">Update repository</label>
        <input id={`${id}-image-update-repository`} class={input} bind:value={fields.imageUpdateRepository} autocomplete="off" />
      </div>
      <div class="space-y-1">
        <label for={`${id}-image-update-maximum`} class="text-sm font-medium">Maximum version</label>
        <input id={`${id}-image-update-maximum`} class={input} bind:value={fields.imageUpdateMaximum} autocomplete="off" />
      </div>
    {/if}
    {#if imageVersion}<p class="break-all text-xs text-muted-foreground-1 sm:col-span-2">Current image version {imageVersion}</p>{/if}
    {#if pin}<p class="break-all text-xs text-muted-foreground-1 sm:col-span-2">Current image digest {pin}</p>{/if}
  </div>

  <fieldset class="space-y-2 rounded-lg border border-line-2 p-3">
    <legend class="px-1 text-sm font-medium">Startup</legend>
    <label class="flex items-center gap-2 text-sm">
      <input type="checkbox" bind:checked={fields.hasStartup} /> Run a startup script
    </label>
    {#if fields.hasStartup}
      <div class="space-y-1">
        <label for={`${id}-script`} class="text-sm">Startup script</label>
        <textarea id={`${id}-script`} class={`${input} font-mono`} bind:value={fields.script} rows="5" spellcheck="false"></textarea>
      </div>
      <div class="space-y-1">
        <label for={`${id}-timeout`} class="text-sm">Timeout in seconds</label>
        <input id={`${id}-timeout`} type="number" min="1" class={`${input} max-w-36`} bind:value={fields.timeout} />
      </div>
    {/if}
  </fieldset>

  <div class="space-y-2">
    <EnvironmentCatalogBrowser kind="skills" bind:sections={fields.sections} />
    <EnvironmentCatalogBrowser kind="rules" bind:sections={fields.sections} {savedRulePins} />
    <EnvironmentCatalogBrowser kind="mcp" bind:sections={fields.sections} {savedMcpPins} />
    <EnvironmentInlineMcpServers bind:value={fields.sections.mcps} hasImage={!!fields.image.trim()} />
    <EnvironmentMcpPermissions {reference} bind:value={fields.sections.mcps} />
    {#each environmentSectionKeys as key (key)}
      {#if key === 'plugins'}
      <EnvironmentPluginFields {reference} bind:value={fields.sections.plugins} />
      {:else if key === 'repositories'}
      <EnvironmentRepositories saved={savedRepositories} bind:value={fields.sections.repositories} hasImage={!!fields.image.trim()} />
      {:else if key === 'variables'}
      <EnvironmentVariables bind:value={fields.sections.variables} bindings={fields.sections.secrets} />
      {:else if key === 'packages'}
      <EnvironmentPackageAccess bind:value={fields.sections.packages} />
      {:else if key === 'access' || key === 'detection'}
      <details class="rounded-lg border border-line-2" ontoggle={event => {
        if (event.currentTarget.open && !effectiveRules && !rulesError) void loadRules();
      }}>
        <summary class="cursor-pointer px-3 py-2 text-sm font-medium">{environmentSections[key]}</summary>
        <div class="space-y-3 p-3 pt-0">
          <EnvironmentCustomRules kind={key} bind:value={fields.sections[key]} />
          {#if reference}
            <details class="rounded-md border border-line-2 p-2">
              <summary class="cursor-pointer text-xs font-medium">Effective rules for the saved revision</summary>
              <div class="mt-2">
                {#if effectiveRules}
                  <EnvironmentRuleView rules={effectiveRules[key]} bind:value={fields.sections[key]} />
                {:else if rulesError}
                  <p role="alert" class="text-xs text-destructive-text">{rulesError}</p>
                  <button type="button" class="text-xs text-primary hover:underline" onclick={loadRules}>Retry effective rules</button>
                {:else}
                  <p role="status" class="text-xs text-muted-foreground-1">Loading effective rules…</p>
                {/if}
              </div>
            </details>
          {/if}
          <details class="rounded-md border border-line-2 p-2">
            <summary class="cursor-pointer text-xs font-medium">Edit rule definitions</summary>
            <label for={`${id}-${key}`} class="mt-2 block text-xs text-muted-foreground-1">{environmentSections[key]} (JSON)</label>
            <textarea id={`${id}-${key}`} class={`${input} font-mono`} bind:value={fields.sections[key]} rows="5" spellcheck="false"></textarea>
          </details>
        </div>
      </details>
      {:else}
      <details class="rounded-lg border border-line-2">
        <summary class="cursor-pointer px-3 py-2 text-sm font-medium">{environmentSections[key]}</summary>
        <div class="space-y-1 p-3 pt-0">
          <label for={`${id}-${key}`} class="text-xs text-muted-foreground-1">{environmentSections[key]} (JSON)</label>
          {#if key === 'secrets'}<p class="text-xs text-muted-foreground-1">Use credential binding IDs.</p>{/if}
          <textarea id={`${id}-${key}`} class={`${input} font-mono`} bind:value={fields.sections[key]} rows="5" spellcheck="false"></textarea>
        </div>
      </details>
      {/if}
    {/each}
  </div>
</div>
