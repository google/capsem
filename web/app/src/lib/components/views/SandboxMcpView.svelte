<script lang="ts">
  import { onMount } from 'svelte';
  import { VmMcpDefinitionPin, type VmMcpServerKind, type VmMcpServersResponse, type VmMcpToolsResponse } from '@capsem/sdk';
  import { listSandboxMcpServers, listSandboxMcpTools } from '../../api';
  import { sessionActionError } from '../../models/session-action-error';

  let { vmId }: { vmId: string } = $props();
  let inventory = $state<VmMcpServersResponse | null>(null);
  let tools = $state<VmMcpToolsResponse | null>(null);
  let selected = $state('');
  let search = $state('');
  let error = $state<string | null>(null);
  let pending: AbortController | null = null;

  const kinds: Record<VmMcpServerKind, string> = { builtin: 'Built-in', remote: 'Remote', sandbox: 'Sandbox process' };
  let query = $derived(search.trim().toLowerCase());
  let matchingTools = $derived((tools?.tools ?? []).filter(tool =>
    [tool.original_name, tool.description ?? ''].some(text => text.toLowerCase().includes(query))));

  function beginRead() {
    pending?.abort();
    pending = new AbortController();
    error = null;
    tools = null;
    search = '';
    return pending.signal;
  }

  async function reload() {
    const signal = beginRead();
    selected = '';
    inventory = null;
    try {
      const result = await listSandboxMcpServers(vmId, signal);
      if (!signal.aborted) inventory = result;
    } catch (reason) {
      if (!signal.aborted) error = sessionActionError(reason);
    }
  }

  async function openTools(server: string) {
    const generation = inventory?.owner_generation;
    if (!generation) return;
    const signal = beginRead();
    selected = server;
    try {
      const result = await listSandboxMcpTools(vmId, server, signal);
      if (signal.aborted) return;
      if (result.owner_generation !== generation) {
        inventory = null;
        selected = '';
        error = 'The sandbox restarted. Reload MCP servers to see the current inventory.';
      } else {
        tools = result;
      }
    } catch (reason) {
      if (!signal.aborted) error = sessionActionError(reason);
    }
  }

  onMount(() => {
    void reload();
    return () => pending?.abort();
  });
</script>

<div class="h-full overflow-auto">
  <section class="mx-auto max-w-4xl space-y-4 p-5" aria-label="Sandbox MCP inventory">
    <div class="flex flex-wrap items-center justify-between gap-3">
      <h1 class="text-lg font-medium">Sandbox MCP servers</h1>
      <button type="button" class="rounded-lg border border-line-2 px-3 py-1.5 text-sm hover:bg-muted-hover"
        onclick={reload}>Reload MCP servers</button>
    </div>
    {#if error}<p role="alert" class="text-sm text-destructive-text">{error}</p>{/if}
    {#if inventory}
      <ul class="divide-y divide-card-divider rounded-lg border border-line-2">
        {#each inventory.servers as server (server.name)}
          <li>
            <button type="button" class="flex w-full flex-wrap justify-between gap-2 px-3 py-2 text-start text-sm hover:bg-muted-hover"
              aria-expanded={selected === server.name} onclick={() => openTools(server.name)}>
              <span class="break-all font-medium">{server.name}</span>
              <span class="text-xs text-muted-foreground-1">
                {kinds[server.kind]} · {server.enabled ? (server.connected ? 'Connected' : 'Disconnected') : 'Disabled'}
                · {server.tool_count} {server.tool_count === 1 ? 'tool' : 'tools'}
              </span>
            </button>
          </li>
        {:else}
          <li class="p-3 text-sm text-muted-foreground-1">No MCP servers reported for this sandbox.</li>
        {/each}
      </ul>
      {#if selected}
        <section class="space-y-2" aria-label={`Tools for ${selected}`}>
          <h2 class="break-all text-sm font-medium">Tools for {selected}</h2>
          {#if tools}
            {#if tools.tools.length}
              <label class="flex flex-wrap items-center gap-2 text-sm">
                Filter tools
                <input type="search" class="rounded-md border border-line-2 bg-background-1 px-2 py-1" bind:value={search} />
              </label>
            {/if}
            <ul class="divide-y divide-card-divider rounded-lg border border-line-2">
              {#each matchingTools as tool (tool.namespaced_name)}
                <li class="space-y-1 p-3 text-sm">
                  <p class="break-all font-mono">{tool.original_name}</p>
                  {#if tool.description}<p class="break-words text-muted-foreground-1">{tool.description}</p>{/if}
                  <p class="break-all font-mono text-xs text-muted-foreground-1">Definition digest {tool.definition_digest}</p>
                  {#if tool.definition_pin === VmMcpDefinitionPin.CHANGED}
                    <p role="alert" class="text-xs text-destructive-text">The definition changed since it was approved. Calls are blocked until you approve it in the environment's MCP permissions.</p>
                  {:else if tool.definition_pin === VmMcpDefinitionPin.APPROVED}
                    <p class="text-xs text-muted-foreground-1">Approved definition</p>
                  {/if}
                </li>
              {:else}
                <li class="p-3 text-sm text-muted-foreground-1">{tools.tools.length ? 'No tools match the filter.' : 'No tools reported.'}</li>
              {/each}
            </ul>
          {:else if !error}
            <p role="status" class="text-sm text-muted-foreground-1">Loading tools…</p>
          {/if}
        </section>
      {/if}
    {:else if !error}
      <p role="status" class="text-sm text-muted-foreground-1">Loading MCP servers…</p>
    {/if}
  </section>
</div>
