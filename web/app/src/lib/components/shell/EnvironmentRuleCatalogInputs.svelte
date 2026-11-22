<script lang="ts">
  import { untrack } from 'svelte';
  import type { CatalogRuleParameter, RuleCatalogDetailResponse } from '@capsem/sdk';
  import type { RuleParameterValues } from '../../models/environment-catalog';
  import type { SettingValue, SettingsLeaf } from '../../types/settings';
  import SelectControl from '../settings/widgets/SelectControl.svelte';
  import ToggleControl from '../settings/widgets/ToggleControl.svelte';

  let { detail, initial, selected, stale, onstage }: {
    detail: RuleCatalogDetailResponse;
    initial?: RuleParameterValues;
    selected: boolean;
    stale: boolean;
    onstage: (values: RuleParameterValues) => void;
  } = $props();
  const id = $props.id();
  const input = 'block w-full rounded-md border border-line-2 bg-background-1 px-2.5 py-1.5 text-sm';
  let values = $state<RuleParameterValues>(untrack(() => ({ ...initial })));
  const parameters = $derived(Object.entries(detail.parameters));

  function leaf(name: string, parameter: CatalogRuleParameter): SettingsLeaf {
    return {
      id: name, kind: 'leaf', name, category: '', description: '',
      setting_type: parameter.type === 'boolean' ? 'bool' : 'text', default_value: parameter.default,
      effective_value: Object.hasOwn(values, name) ? values[name] : parameter.default,
      source: 'user', modified: null, corp_locked: false, enabled_by: null, enabled: !stale,
      metadata: { choices: parameter.type === 'choice' ? parameter.choices : [], domains: [], min: null, max: null, rules: {} },
    };
  }

  function setValue(name: string, parameter: CatalogRuleParameter, value: SettingValue) {
    if (value === parameter.default) {
      const next = { ...values };
      delete next[name];
      values = next;
    } else if (typeof value === 'boolean' || typeof value === 'number' || typeof value === 'string') {
      values = { ...values, [name]: value };
    }
  }
</script>

{#if stale}
  <p role="status" class="text-xs text-muted-foreground-1">This version differs from the saved digest. Choose a new version to replace it.</p>
{:else}
  <form class="space-y-2" onsubmit={event => { event.preventDefault(); onstage(values); }}>
    {#if parameters.length}
      <fieldset class="space-y-2 rounded-md border border-line-2 p-2">
        <legend class="px-1 text-xs font-medium">Rule parameters</legend>
        {#each parameters as [name, parameter], index (name)}
          {@const value = Object.hasOwn(values, name) ? values[name] : parameter.default}
          {#if parameter.type === 'boolean'}
            <ToggleControl leaf={leaf(name, parameter)} onchange={next => setValue(name, parameter, next)} />
          {:else if parameter.type === 'choice'}
            <SelectControl leaf={leaf(name, parameter)} onchange={next => setValue(name, parameter, next)} />
          {:else if parameter.type === 'integer'}
            <div>
              <label for={`${id}-${index}`} class="text-xs font-medium">{name}</label>
              <input id={`${id}-${index}`} class={input} type="number" value={typeof value === 'number' && Number.isFinite(value) ? value : undefined}
                min={parameter.min} max={parameter.max} step="1" required aria-describedby={`${id}-${index}-limit`}
                oninput={event => setValue(name, parameter, event.currentTarget.valueAsNumber)} />
              <p id={`${id}-${index}-limit`} class="text-xs text-muted-foreground-1">{parameter.min} to {parameter.max}</p>
            </div>
          {:else}
            <div>
              <label for={`${id}-${index}`} class="text-xs font-medium">{name}</label>
              <textarea id={`${id}-${index}`} class={input} rows="2" required={!parameter.allow_empty} aria-describedby={`${id}-${index}-limit`}
                value={typeof value === 'string' ? value : ''} oninput={event => setValue(name, parameter, event.currentTarget.value)}></textarea>
              <p id={`${id}-${index}-limit`} class="text-xs text-muted-foreground-1">Up to {parameter.max_bytes} UTF-8 bytes</p>
            </div>
          {/if}
        {/each}
        {#if Object.keys(values).length}
          <button class="text-xs text-primary hover:underline" type="button" onclick={() => values = {}}>Use published defaults</button>
        {/if}
      </fieldset>
    {/if}
    <button type="submit" disabled={selected && !parameters.length}
      class="rounded-md bg-primary px-2.5 py-1.5 text-xs font-medium text-primary-foreground hover:bg-primary-hover disabled:opacity-50">
      {selected ? (parameters.length ? 'Update rule in draft' : 'Selected in draft') : 'Add rule to draft'}
    </button>
  </form>
{/if}
