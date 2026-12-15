<script lang="ts">
  import { EnvironmentCapabilityDecision as Decision } from '@capsem/sdk';
  import { mcpCatalogDraft, mcpPermissionServerIds, stageMcpPermission, type McpPermissionChange } from '../../models/environment-catalog';
  import { sessionActionError } from '../../models/session-action-error';

  let { value = $bindable() }: { value: string } = $props();
  const id = $props.id();
  const input = 'rounded-md border border-line-2 bg-background-1 px-2.5 py-1.5 text-sm text-foreground';
  const decisions = [
    { value: Decision.BLOCK, label: 'Block' },
    { value: Decision.ASK, label: 'Ask' },
    { value: Decision.ALLOW, label: 'Allow' },
  ];

  let selectedServer = $state('local');
  let toolName = $state('');
  let toolDecision = $state(Decision.BLOCK);
  let error = $state<string | null>(null);
  let draft = $derived(mcpCatalogDraft(value));
  let servers = $derived(draft ? mcpPermissionServerIds(draft) : []);
  let server = $derived(servers.includes(selectedServer) ? selectedServer : 'local');
  let permission = $derived(draft?.permissions && Object.hasOwn(draft.permissions, server) ? draft.permissions[server] : undefined);
  let tools = $derived(permission?.tools ?? {});

  function chooseServer(next: string) {
    selectedServer = next;
    toolName = '';
    toolDecision = Decision.BLOCK;
    error = null;
  }

  $effect(() => {
    if (draft && !servers.includes(selectedServer)) chooseServer('local');
  });

  function stage(change: McpPermissionChange) {
    try {
      value = stageMcpPermission(value, server, change);
      error = null;
      return true;
    } catch (reason) {
      error = sessionActionError(reason);
      return false;
    }
  }
</script>

<details class="rounded-lg border border-line-2">
  <summary class="cursor-pointer px-3 py-2 text-sm font-medium">MCP permissions</summary>
  <div class="space-y-3 p-3 pt-0">
    {#if draft}
      <p class="text-xs text-muted-foreground-1">Changes apply through environment review. Corporate rules still apply.</p>
      <div class="flex flex-wrap items-center gap-2 text-sm">
        <label for={`${id}-server`}>MCP server</label>
        <select id={`${id}-server`} class={input} value={server} onchange={event => chooseServer(event.currentTarget.value)}>
          {#each servers as key (key)}<option value={key}>{key === 'local' ? 'Built-in tools (local)' : key}</option>{/each}
        </select>
      </div>
      <label class="flex items-center gap-2 text-sm">
        <input type="checkbox" checked={permission?.enabled ?? true} onchange={event => stage({ enabled: event.currentTarget.checked })} />
        Enable server in draft
      </label>
      <div class="flex flex-wrap items-center gap-2 text-sm">
        <label for={`${id}-default`}>Server default</label>
        <select id={`${id}-default`} class={input} value={permission?.default ?? Decision.BLOCK}
          onchange={event => stage({ default: event.currentTarget.value as Decision })}>
          {#each decisions as decision (decision.value)}<option value={decision.value}>{decision.label}</option>{/each}
        </select>
      </div>
      {#each Object.entries(tools) as [tool, decision] (tool)}
        <label class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-line-2 p-2 text-sm">
          <span class="break-all font-mono">{tool}</span>
          <select class={input} value={decision} aria-label={`Permission for ${tool}`}
            onchange={event => stage({ tool, decision: event.currentTarget.value as Decision | 'inherit' })}>
            <option value="inherit">Inherit server default</option>
            {#each decisions as option (option.value)}<option value={option.value}>{option.label}</option>{/each}
          </select>
        </label>
      {/each}
      <form class="flex flex-wrap items-end gap-2" onsubmit={event => {
        event.preventDefault();
        if (stage({ tool: toolName, decision: toolDecision })) toolName = '';
      }}>
        <label class="flex flex-1 flex-col gap-1 text-xs">
          Exact tool name
          <input class={input} bind:value={toolName} required autocomplete="off" spellcheck="false" />
        </label>
        <div class="flex flex-col gap-1 text-xs">
          <label for={`${id}-new-tool-decision`}>Tool permission</label>
          <select id={`${id}-new-tool-decision`} class={input} bind:value={toolDecision}>
            {#each decisions as decision (decision.value)}<option value={decision.value}>{decision.label}</option>{/each}
          </select>
        </div>
        <button type="submit" class="rounded-md border border-line-2 px-2.5 py-1.5 text-sm disabled:opacity-50"
          disabled={!toolName.trim() || Object.hasOwn(tools, toolName)}>Add tool override</button>
      </form>
      {#if error}<p role="alert" class="text-xs text-destructive-text">{error}</p>{/if}
    {:else}
      <p class="text-xs text-destructive-text">Correct the MCP servers and permissions JSON to edit permissions here.</p>
    {/if}
  </div>
</details>
