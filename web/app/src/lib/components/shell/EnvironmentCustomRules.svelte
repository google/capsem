<script lang="ts">
  import { DetectionLevel, EnvironmentCapabilityDecision } from '@capsem/sdk';
  import { customEnvironmentRules, stageCustomEnvironmentRule, type CustomEnvironmentRule, type CustomRuleSection } from '../../models/environment-custom-rules';
  import { sessionActionError } from '../../models/session-action-error';

  let { value = $bindable(), kind }: { value: string; kind: CustomRuleSection } = $props();
  const prefix = $props.id();
  const button = 'rounded-md border border-line-2 px-2.5 py-1.5 text-sm';
  const input = 'w-full rounded-md border border-line-2 bg-background-1 px-2.5 py-1.5 text-sm text-foreground';
  const actions = Object.values(EnvironmentCapabilityDecision);
  const levels = Object.values(DetectionLevel);
  let rules = $derived(customEnvironmentRules(value, kind));
  let previous = $state.raw<CustomEnvironmentRule>();
  let draft = $state<{
    id: string; name: string; condition: string; enabled: boolean;
    action: EnvironmentCapabilityDecision; priority: number | undefined; level: DetectionLevel;
  } | null>(null);
  let error = $state<string | null>(null);

  function open(existing: CustomEnvironmentRule | undefined) {
    previous = existing;
    const rule = existing?.rule;
    draft = {
      id: existing?.id ?? '', name: rule?.name ?? '', condition: rule?.match ?? '', enabled: rule?.enabled !== false,
      action: rule && 'action' in rule ? rule.action : EnvironmentCapabilityDecision.BLOCK,
      priority: rule && 'priority' in rule ? rule.priority ?? undefined : undefined,
      level: rule && 'level' in rule ? rule.level : DetectionLevel.INFORMATIONAL,
    };
    error = null;
  }

  function stage(remove = false) {
    if (!draft) return;
    const common = { name: draft.name, match: draft.condition, enabled: draft.enabled };
    const rule = kind === 'access'
      ? { ...common, action: draft.action, ...(draft.priority === undefined ? {} : { priority: draft.priority }) }
      : { ...common, level: draft.level };
    try {
      value = stageCustomEnvironmentRule(value, kind, previous, remove ? undefined : { id: draft.id, rule });
      draft = null;
    } catch (reason) {
      error = sessionActionError(reason);
    }
  }
</script>

<div class="space-y-2">
  {#if rules}
    {#each rules as entry (entry.id)}
      <div class="flex items-start justify-between gap-2 rounded-md border border-line-2 p-2" role="group" aria-label={`Draft rule ${entry.id}`}>
        <div class="min-w-0">
          <p class="break-words text-sm font-medium">{entry.rule.name}</p>
          <p class="break-all text-xs text-muted-foreground-1">
            <code>{entry.id}</code> · {'action' in entry.rule ? entry.rule.action : entry.rule.level}
            {#if entry.rule.enabled === false} · Disabled{/if}
          </p>
        </div>
        <button type="button" class={button} aria-label={`Edit rule ${entry.id}`} onclick={() => open(entry)}>Edit</button>
      </div>
    {/each}
    {#if draft}
      <form class="space-y-2 rounded-md border border-line-2 p-2" onsubmit={event => { event.preventDefault(); stage(); }}>
        <div class="grid gap-2 sm:grid-cols-2">
          <div>
            <label for={`${prefix}-id`} class="text-xs">Rule ID</label>
            <input id={`${prefix}-id`} class={`${input} font-mono`} bind:value={draft.id} required maxlength="64" autocomplete="off" spellcheck="false" />
          </div>
          <div>
            <label for={`${prefix}-name`} class="text-xs">Rule name</label>
            <input id={`${prefix}-name`} class={input} bind:value={draft.name} required autocomplete="off" />
          </div>
        </div>
        <div>
          <label for={`${prefix}-match`} class="text-xs">Match expression</label>
          <textarea id={`${prefix}-match`} class={`${input} font-mono`} bind:value={draft.condition} required rows="3" spellcheck="false"></textarea>
        </div>
        {#if kind === 'access'}
          <div class="grid gap-2 sm:grid-cols-2">
            <div>
              <label for={`${prefix}-action`} class="text-xs">Action</label>
              <select id={`${prefix}-action`} class={`${input} capitalize`} bind:value={draft.action}>
                {#each actions as action (action)}<option value={action}>{action}</option>{/each}
              </select>
            </div>
            <div>
              <label for={`${prefix}-priority`} class="text-xs">Priority (optional)</label>
              <input id={`${prefix}-priority`} class={input} type="number" min="10" max="1000" bind:value={draft.priority} />
            </div>
          </div>
        {:else}
          <div>
            <label for={`${prefix}-level`} class="text-xs">Severity</label>
            <select id={`${prefix}-level`} class={`${input} capitalize`} bind:value={draft.level}>
              {#each levels as level (level)}<option value={level}>{level}</option>{/each}
            </select>
          </div>
        {/if}
        <label class="flex items-center gap-2 text-sm"><input type="checkbox" bind:checked={draft.enabled} /> Enabled</label>
        {#if error}<p class="text-xs text-destructive-text" role="alert">{error}</p>{/if}
        <div class="flex flex-wrap gap-2">
          <button type="submit" class={`${button} text-primary`}>Stage {kind} rule</button>
          {#if previous}
            <button type="button" class={`${button} text-destructive-text`} onclick={() => stage(true)}>Remove rule from draft</button>
          {/if}
          <button type="button" class={button} onclick={() => { draft = null; }}>Cancel rule edit</button>
        </div>
      </form>
    {:else}
      <button type="button" class={button} onclick={() => open(undefined)}>Add {kind} rule</button>
    {/if}
  {:else}
    <p class="text-xs text-destructive-text" role="alert">Correct the rule definitions in the JSON editor.</p>
  {/if}
</div>
