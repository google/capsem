<script lang="ts">
  import { untrack } from 'svelte';
  import type { McpCatalogDetailResponse } from '@capsem/sdk';
  import type { McpCatalogInput } from '../../models/environment-editor';
  import EnvironmentMcpLaunch from './EnvironmentMcpLaunch.svelte';

  let { detail, initial, selected, onstage }: {
    detail: McpCatalogDetailResponse;
    initial?: McpCatalogInput;
    selected: boolean;
    onstage: (input: McpCatalogInput) => void;
  } = $props();
  const inputClass = 'w-full rounded-md border border-line-2 bg-background-1 px-2.5 py-1.5 text-sm';
  let values = $state(untrack(() => Object.entries(
    detail.definition.kind === 'remote' ? detail.definition.headers ?? {} : detail.definition.variables ?? {},
  ).map(([name, requirement]) => {
    const saved = initial?.values && Object.hasOwn(initial.values, name) ? initial.values[name] : undefined;
    return { name, ...requirement, value: saved ?? '', savedEmpty: saved === '' };
  })));
  // Saving refuses MCP credential bindings, so the draft never collects one.
  const credentials = $derived(detail.definition.kind === 'remote'
    ? (detail.definition.secret_binding ? [detail.definition.secret_binding] : [])
    : Object.values(detail.definition.secret_variables ?? {}));
  const needsCredential = $derived(credentials.some(credential => credential.required));

  function submit(event: SubmitEvent) {
    event.preventDefault();
    onstage({
      values: Object.fromEntries(values.filter(field => field.value !== '' || field.savedEmpty).map(field => [field.name, field.value])),
    });
  }
</script>

<EnvironmentMcpLaunch definition={detail.definition} />
{#if detail.published_tools?.length}
  <details class="space-y-2 text-xs">
    <summary class="cursor-pointer font-medium">Published tool index</summary>
    <ul class="space-y-2">
      {#each detail.published_tools as tool (tool.name)}
        <li><span class="break-words font-mono">{tool.name}</span>{#if tool.description}<p class="whitespace-pre-wrap break-words">{tool.description}</p>{/if}</li>
      {/each}
    </ul>
  </details>
{/if}
<form class="space-y-3" onsubmit={submit}>
  {#each values as field (field.name)}
    <label class="block min-w-0 space-y-1">
      <span class="block break-words text-xs font-medium">{field.name}{field.required ? ' (required)' : ''}</span>
      <span class="block break-words text-xs text-muted-foreground-1">{field.description}</span>
      {#if detail.definition.kind === 'sandbox'}
        <textarea rows="2" class={inputClass} bind:value={field.value} required={field.required && !field.savedEmpty}></textarea>
      {:else}
        <input type="text" class={inputClass} bind:value={field.value} required={field.required && !field.savedEmpty} />
      {/if}
    </label>
  {/each}
  {#if credentials.length}
    <p class="text-xs text-muted-foreground-1" role={needsCredential ? 'alert' : undefined}>
      {needsCredential
        ? 'This server requires a stored credential. MCP servers cannot use stored credentials yet, so it cannot be added.'
        : 'This server can use a stored credential, but MCP servers cannot use one yet. It will run without it.'}
    </p>
  {/if}
  <button type="submit" disabled={needsCredential} class="rounded-md bg-primary px-2.5 py-1.5 text-xs font-medium text-primary-foreground hover:bg-primary-hover disabled:opacity-50">
    {selected ? 'Update MCP server in draft' : 'Add MCP server to draft'}
  </button>
</form>
