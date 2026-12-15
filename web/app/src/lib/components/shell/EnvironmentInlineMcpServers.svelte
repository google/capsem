<script lang="ts">
  import type { EnvironmentMcpDefinition } from '@capsem/sdk';
  import { mcpCatalogDraft, stageInlineMcpServer } from '../../models/environment-catalog';
  import { sessionActionError } from '../../models/session-action-error';

  let { value = $bindable(), hasImage }: { value: string; hasImage: boolean } = $props();
  const id = $props.id();
  const input = 'w-full rounded-md border border-line-2 bg-background-1 px-2.5 py-1.5 text-sm text-foreground';
  const button = 'rounded-md border border-line-2 px-2.5 py-1.5 text-sm';
  let draft = $derived(mcpCatalogDraft(value));
  let editing = $state(false);
  let previous = $state.raw<EnvironmentMcpDefinition>();
  let serverId = $state('');
  let kind = $state<EnvironmentMcpDefinition['kind']>('remote');
  let url = $state('');
  let executable = $state('');
  let args = $state<string[]>([]);
  let workdir = $state('');
  let error = $state<string | null>(null);

  function open(key: string, server: EnvironmentMcpDefinition | undefined) {
    previous = server;
    serverId = key;
    kind = server?.kind ?? 'remote';
    url = server?.kind === 'remote' ? server.url : '';
    executable = server?.kind === 'sandbox' ? server.executable : '';
    args = server?.kind === 'sandbox' ? [...(server.args ?? [])] : [];
    workdir = server?.kind === 'sandbox' ? server.workdir ?? '' : '';
    error = null;
    editing = true;
  }

  function stage(remove = false) {
    try {
      if (remove && previous) {
        value = stageInlineMcpServer(value, serverId, { previous });
      } else {
        const saved = previous?.kind === 'sandbox' ? previous : undefined;
        const launch = kind === 'remote' ? { kind, url: url.trim() } : {
          kind, executable, args: args.length || saved?.args ? [...args] : undefined,
          workdir: workdir || (saved?.workdir === null ? null : undefined),
        };
        value = stageInlineMcpServer(value, serverId, { previous, launch, hasImage });
      }
      editing = false;
    } catch (reason) {
      error = sessionActionError(reason);
    }
  }
</script>

<details class="rounded-lg border border-line-2">
  <summary class="cursor-pointer px-3 py-2 text-sm font-medium">Custom MCP servers</summary>
  <div class="space-y-3 p-3 pt-0">
    {#if draft}
      {#each Object.entries(draft.servers ?? {}) as [key, server] (key)}
        <div class="flex items-center justify-between gap-2 text-sm">
          <span class="break-all"><span class="font-mono">{key}</span> · {server.kind === 'remote' ? 'Remote endpoint' : 'Sandbox command'}</span>
          <button type="button" class={button} aria-label={`Edit ${key}`} onclick={() => open(key, server)}>Edit</button>
        </div>
      {/each}
      {#if editing}
        <form class="space-y-2 rounded-md border border-line-2 p-2" onsubmit={event => { event.preventDefault(); stage(); }}>
          <div class="grid gap-2 sm:grid-cols-2">
            <div>
              <label for={`${id}-server-id`} class="text-xs">Server ID</label>
              <input id={`${id}-server-id`} class={input} bind:value={serverId} readonly={!!previous} maxlength="64" required autocomplete="off" />
            </div>
            <div>
              <label for={`${id}-transport`} class="text-xs">Transport</label>
              <select id={`${id}-transport`} class={input} bind:value={kind} disabled={!!previous}>
                <option value="remote">Remote endpoint</option>
                <option value="sandbox">Sandbox command</option>
              </select>
            </div>
          </div>
          {#if kind === 'remote'}
            <div>
              <label for={`${id}-endpoint`} class="text-xs">Endpoint URL</label>
              <input id={`${id}-endpoint`} type="url" class={input} bind:value={url} required spellcheck="false" autocomplete="off" />
            </div>
          {:else}
            {#if !hasImage}<p class="text-xs text-muted-foreground-1">Choose an image to run an MCP command inside the sandbox.</p>{/if}
            <div>
              <label for={`${id}-executable`} class="text-xs">Executable</label>
              <input id={`${id}-executable`} class={`${input} font-mono`} bind:value={executable} required spellcheck="false" autocomplete="off" />
            </div>
            {#each args as _, index (index)}
              <div class="flex items-end gap-2">
                <div class="min-w-0 flex-1">
                  <label for={`${id}-arg-${index}`} class="text-xs">Argument {index + 1}</label>
                  <textarea id={`${id}-arg-${index}`} class={`${input} block font-mono`} bind:value={args[index]} rows="1" spellcheck="false"></textarea>
                </div>
                <button type="button" class={button} aria-label={`Remove argument ${index + 1}`} onclick={() => args.splice(index, 1)}>Remove</button>
              </div>
            {/each}
            <button type="button" class={button} onclick={() => args.push('')}>Add argument</button>
            <div>
              <label for={`${id}-workdir`} class="text-xs">Working directory (optional)</label>
              <input id={`${id}-workdir`} class={`${input} font-mono`} bind:value={workdir} spellcheck="false" autocomplete="off" />
            </div>
          {/if}
          {#if error}<p role="alert" class="text-xs text-destructive-text">{error}</p>{/if}
          <div class="flex flex-wrap gap-2">
            <button type="submit" class={`${button} text-primary disabled:opacity-50`} disabled={kind === 'sandbox' && !hasImage}>Stage server</button>
            {#if previous}<button type="button" class={`${button} text-destructive-text`} onclick={() => stage(true)}>Remove server from draft</button>{/if}
            <button type="button" class={button} onclick={() => editing = false}>Cancel server edit</button>
          </div>
        </form>
      {:else}
        <button type="button" class={button} onclick={() => open('', undefined)}>Add custom MCP server</button>
      {/if}
    {:else}
      <p class="text-xs text-destructive-text">Correct the MCP servers and permissions JSON to edit custom servers here.</p>
    {/if}
  </div>
</details>
