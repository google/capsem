<script lang="ts">
  import { environmentVariables, stageEnvironmentVariable } from '../../models/environment-variables';
  import { sessionActionError } from '../../models/session-action-error';

  let { value = $bindable(), bindings }: { value: string; bindings: string } = $props();
  const id = $props.id();
  const input = 'w-full rounded-md border border-line-2 bg-background-1 px-2.5 py-1.5 text-sm font-mono text-foreground';
  const button = 'rounded-md border border-line-2 px-2.5 py-1.5 text-sm';
  let variables = $derived(environmentVariables(value));
  let previous = $state.raw<{ name: string; value: string }>();
  let editing = $state<{ name: string; value: string } | null>(null);
  let error = $state<string | null>(null);

  function open(variable: { name: string; value: string } | undefined) {
    previous = variable;
    editing = variable ? { ...variable } : { name: '', value: '' };
    error = null;
  }

  function stage(remove = false) {
    if (!editing) return;
    try {
      value = stageEnvironmentVariable(value, remove && previous ? { previous } : { previous, next: { ...editing }, bindings });
      editing = null;
    } catch (reason) {
      error = sessionActionError(reason);
    }
  }
</script>

<details class="rounded-lg border border-line-2">
  <summary class="cursor-pointer px-3 py-2 text-sm font-medium">Environment variables</summary>
  <div class="space-y-3 p-3 pt-0">
    <p class="text-xs text-muted-foreground-1">Ordinary values are stored with the environment revision. Use Secret bindings for credentials.</p>
    {#if variables}
      {#each Object.entries(variables) as [name, configured] (name)}
        <div class="flex items-start justify-between gap-2 rounded-md border border-line-2 p-2">
          <div class="min-w-0">
            <p class="break-all font-mono text-sm">{name}</p>
            {#if configured !== ''}
              <pre class="max-h-24 overflow-y-auto whitespace-pre-wrap break-all text-xs text-muted-foreground-1">{configured}</pre>
            {:else}
              <p class="text-xs text-muted-foreground-1">Empty value</p>
            {/if}
          </div>
          <button type="button" class={button} aria-label={`Edit variable ${name}`} onclick={() => open({ name, value: configured })}>Edit</button>
        </div>
      {/each}
      {#if editing}
        <form class="space-y-2 rounded-md border border-line-2 p-2" onsubmit={event => { event.preventDefault(); stage(); }}>
          <div>
            <label for={`${id}-name`} class="text-xs">Variable name</label>
            <input id={`${id}-name`} class={input} bind:value={editing.name} required autocomplete="off" spellcheck="false" />
          </div>
          <div>
            <label for={`${id}-value`} class="text-xs">Variable value</label>
            <textarea id={`${id}-value`} class={input} bind:value={editing.value} rows="3" spellcheck="false"></textarea>
          </div>
          {#if error}<p role="alert" class="text-xs text-destructive-text">{error}</p>{/if}
          <div class="flex flex-wrap gap-2">
            <button type="submit" class={`${button} text-primary`}>Stage variable</button>
            {#if previous}<button type="button" class={`${button} text-destructive-text`} onclick={() => stage(true)}>Remove variable from draft</button>{/if}
            <button type="button" class={button} onclick={() => editing = null}>Cancel variable edit</button>
          </div>
        </form>
      {:else}
        <button type="button" class={button} onclick={() => open(undefined)}>Add variable</button>
      {/if}
    {:else}
      <p class="text-xs text-destructive-text">Correct the environment variables JSON to edit them here.</p>
    {/if}
    <details class="rounded-md border border-line-2 p-2">
      <summary class="cursor-pointer text-xs font-medium">Environment variables (JSON)</summary>
      <textarea aria-label="Environment variables (JSON)" class={`${input} mt-2`} bind:value rows="5" spellcheck="false"></textarea>
    </details>
  </div>
</details>
