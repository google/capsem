<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import {
    CatalogSourceOrigin, type CatalogEntryMetadata, type CatalogSnapshot, type CatalogStatus,
    type CatalogRuleKind, type EnvironmentCatalogPin, type McpCatalogDetailResponse, type McpCatalogKind,
    type RuleCatalogDetailResponse, type SkillCatalogDetailResponse,
  } from '@capsem/sdk';
  import { environmentCatalogStatus, getPublishedMcp, getPublishedRule, getPublishedSkill, listEnvironmentCatalog } from '../../api';
  import { ApiError } from '../../gateway-sdk';
  import {
    catalogDraftSelections, catalogSelector, catalogStatusText, currentCatalogSelection, currentRuleParameters, matchesCatalogPin, mcpCatalogDraft,
    removeCatalogSelection, stageMcpCatalogSelection, stageRuleCatalogSelection, stageSkillCatalogSelection, type CatalogDraftSection, type RuleParameterValues,
  } from '../../models/environment-catalog';
  import type { EnvironmentFields, McpCatalogInput } from '../../models/environment-editor';
  import { sessionActionError } from '../../models/session-action-error';
  import EnvironmentMcpCatalogInputs from './EnvironmentMcpCatalogInputs.svelte';
  import EnvironmentRuleCatalogInputs from './EnvironmentRuleCatalogInputs.svelte';

  type Row = { metadata: CatalogEntryMetadata; entryKind?: CatalogRuleKind | McpCatalogKind };

  let { kind, sections = $bindable(), savedMcpPins = [], savedRulePins }: {
    kind: 'skills' | 'rules' | 'mcp';
    sections: EnvironmentFields['sections'];
    savedMcpPins?: EnvironmentCatalogPin[];
    savedRulePins?: Partial<Record<'access' | 'detection', EnvironmentCatalogPin[]>>;
  } = $props();
  const id = $props.id();
  const button = 'rounded-md border border-line-2 px-2.5 py-1.5 text-xs font-medium hover:bg-muted-hover';
  const itemName = $derived(kind === 'skills' ? 'skill' : kind === 'rules' ? 'rule' : 'MCP server');
  const catalogName = $derived(kind === 'mcp' ? 'MCP' : itemName);
  const collectionName = $derived(kind === 'mcp' ? 'MCP servers' : kind);
  const entryKinds = { access: 'Access', detection: 'Detection', remote: 'Remote HTTP', sandbox: 'Sandbox command' };
  const selectedLabels = { skills: 'skills', access: 'access rule presets', detection: 'detection rule presets', mcps: 'MCP catalog servers' };
  let status = $state<CatalogStatus | undefined>();
  let catalog = $state<CatalogSnapshot | null>(null);
  let entries = $state<Row[]>([]);
  let cursor = $state<string | null>(null);
  let search = $state('');
  let submittedSearch = $state('');
  let busy = $state(false);
  let inspecting = $state<string | null>(null);
  let detail = $state<SkillCatalogDetailResponse | RuleCatalogDetailResponse | McpCatalogDetailResponse | null>(null);
  let selectedFile = $state('SKILL.md');
  let problem = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let listRequest: AbortController | undefined;
  let detailRequest: AbortController | undefined;
  let detailTitle = $state<HTMLElement>();
  let detailTrigger: HTMLButtonElement | undefined;
  let searchInput: HTMLInputElement;
  const draftSections = $derived<CatalogDraftSection[]>(kind === 'rules' ? ['access', 'detection'] : [kind === 'mcp' ? 'mcps' : 'skills']);
  const draftSelections = $derived(draftSections.map(section => ({ section, entries: catalogDraftSelections(sections[section], section) })));
  const rowKey = (row: Row) => `${row.metadata.id}:${row.metadata.version}`;
  const target = $derived(kind === 'mcp' ? 'mcps' : detail && 'parameters' in detail ? detail.definition.kind : 'skills');
  const current = $derived(detail ? currentCatalogSelection(sections[target], target, detail.selection.id) : undefined);
  const savedMcp = $derived(target === 'mcps' && detail
    ? savedMcpPins.find(pin => pin.id === detail?.selection.id && pin.version === detail?.selection.version) : undefined);
  const savedRule = $derived(detail && (target === 'access' || target === 'detection')
    ? savedRulePins?.[target]?.find(pin => pin.id === detail?.selection.id && pin.version === detail?.selection.version) : undefined);
  const savedPin = $derived(savedMcp ?? savedRule);
  const expected = $derived(current?.expected_catalog ?? (savedPin ? catalogSelector(savedPin).expected_catalog : null));
  const sameSelection = $derived(!!detail && current?.version === detail.selection.version
    && (!expected || matchesCatalogPin(expected, detail.selection)));
  const currentRuleInput = $derived(sameSelection && detail && (target === 'access' || target === 'detection')
    ? currentRuleParameters(sections[target], target, detail.selection.id) : undefined);
  const mcpDraft = $derived(kind === 'mcp' ? mcpCatalogDraft(sections.mcps) : undefined);
  const mcpInputs = $derived(mcpDraft?.catalog_configuration ?? {});
  const currentMcpInput = $derived(sameSelection && detail && Object.hasOwn(mcpInputs, detail.selection.id)
    ? mcpInputs[detail.selection.id] : undefined);

  function clearDetail() {
    detailRequest?.abort();
    inspecting = null;
    detail = null;
  }

  function report(error: unknown) {
    if (error instanceof ApiError && error.status === 409) {
      catalog = null;
      entries = [];
      cursor = null;
      clearDetail();
      problem = 'The catalog changed. Search again to browse the current snapshot.';
    } else {
      problem = sessionActionError(error);
    }
  }

  async function readStatus(signal: AbortSignal) {
    try {
      const all = await environmentCatalogStatus(signal);
      if (!signal.aborted) status = all.find(item => item.kind === kind);
    } catch {
      if (!signal.aborted) status = undefined;
    }
  }

  async function load(after: string | undefined = undefined) {
    const snapshot = catalog;
    listRequest?.abort();
    clearDetail();
    const controller = new AbortController();
    const signal = controller.signal;
    listRequest = controller;
    busy = true;
    problem = null;
    notice = null;
    if (!after) {
      submittedSearch = search.trim();
      catalog = null;
      cursor = null;
      entries = [];
    }
    try {
      const result = await listEnvironmentCatalog(kind, { signal, search: submittedSearch, ...(after ? { after } : {}) });
      if (signal.aborted) return;
      if (after && (result.catalog.snapshot !== snapshot?.snapshot || result.next_cursor === after)) {
        report(new ApiError(409, 'catalog snapshot changed'));
        return;
      }
      const page = 'skills' in result ? result.skills.map(metadata => ({ metadata }))
        : ('rules' in result ? result.rules : result.mcps).map(entry => ({ metadata: entry.metadata, entryKind: entry.kind }));
      catalog = result.catalog;
      entries = after ? [...entries, ...page] : page;
      cursor = result.next_cursor ?? null;
    } catch (error) {
      if (!signal.aborted) report(error);
    } finally {
      if (!signal.aborted) {
        busy = false;
        void readStatus(signal);
      }
    }
  }

  async function inspect(row: Row, trigger: HTMLButtonElement) {
    const snapshot = catalog;
    if (!snapshot) return;
    clearDetail();
    detailTrigger = trigger;
    problem = null;
    notice = null;
    inspecting = rowKey(row);
    const controller = new AbortController();
    const signal = controller.signal;
    detailRequest = controller;
    const { id: entryId, version } = row.metadata;
    try {
      const result = kind === 'skills' ? await getPublishedSkill(entryId, version, snapshot, signal)
        : kind === 'rules' ? await getPublishedRule(entryId, version, snapshot, signal)
          : await getPublishedMcp(entryId, version, snapshot, signal);
      if (signal.aborted) return;
      detail = result;
      selectedFile = 'SKILL.md';
      await tick();
      if (!signal.aborted) detailTitle?.focus();
    } catch (error) {
      if (!signal.aborted) {
        report(error);
        if (listRequest) void readStatus(listRequest.signal);
      }
    } finally {
      if (!signal.aborted) inspecting = null;
    }
  }

  function stage(pin: EnvironmentCatalogPin, input: McpCatalogInput = {}) {
    try {
      const updating = target === 'mcps' && current;
      if (target === 'mcps') sections.mcps = stageMcpCatalogSelection(sections.mcps, pin, input, savedMcp);
      else sections.skills = stageSkillCatalogSelection(sections.skills, pin);
      const entry = `${detail?.metadata.name ?? pin.id} ${pin.version}`;
      notice = updating ? `Updated ${entry} in the draft.` : `Added ${entry} to the draft.`;
      problem = null;
    } catch (error) {
      problem = sessionActionError(error);
    }
  }

  async function remove(section: CatalogDraftSection, entry: { id: string; version: string }) {
    try {
      sections[section] = removeCatalogSelection(sections[section], section, entry.id);
      if (target === section && detail?.selection.id === entry.id) clearDetail();
      notice = `Removed ${entry.id} ${entry.version} from the draft.`;
      if (catalog) problem = null;
      await tick();
      searchInput?.focus();
    } catch (error) {
      problem = sessionActionError(error);
    }
  }

  function stageRule(rule: RuleCatalogDetailResponse, values: RuleParameterValues) {
    try {
      const section = rule.definition.kind;
      sections[section] = stageRuleCatalogSelection(sections[section], rule, values, savedRule);
      notice = `${rule.metadata.name} ${rule.selection.version} staged for review.`;
      problem = null;
    } catch (error) {
      problem = sessionActionError(error);
    }
  }

  function closeDetail() {
    clearDetail();
    detailTrigger?.focus();
  }

  function toggle(event: Event & { currentTarget: EventTarget & HTMLDetailsElement }) {
    if (event.currentTarget.open) void load();
    else {
      listRequest?.abort();
      clearDetail();
    }
  }

  onDestroy(() => {
    listRequest?.abort();
    detailRequest?.abort();
  });
</script>

<details class="min-w-0 rounded-lg border border-line-2" ontoggle={toggle}>
  <summary class="cursor-pointer px-3 py-2 text-sm font-medium">Browse {catalogName} catalog</summary>
  <section aria-label={`${catalogName[0]?.toUpperCase()}${catalogName.slice(1)} catalog`} class="min-w-0 space-y-3 p-3 pt-0">
    {#if status}
      {@const display = catalogStatusText(status)}
      <div class="space-y-1 rounded-md bg-muted/60 px-3 py-2 text-xs">
        <p class="font-medium">{display.availability}{status.origin ? ` · ${status.origin === CatalogSourceOrigin.CORPORATE ? 'Corporate configuration' : 'Release manifest'}` : ''}</p>
        {#if status.reference}<p class="break-all font-mono">{status.reference}</p>{/if}
        {#if status.digest}<p class="break-all text-muted-foreground-1">Last verified digest {status.digest}</p>{/if}
        {#if status.last_successful_refresh !== null}
          {@const refreshed = new Date(status.last_successful_refresh)}
          <p class="text-muted-foreground-1">Refreshed <time datetime={refreshed.toISOString()}>{refreshed.toLocaleString()}</time></p>
        {/if}
        {#if display.error}<p class="text-muted-foreground-1">{display.error}</p>{/if}
      </div>
    {/if}
    {#each draftSelections as { section, entries } (section)}
      {#if entries.length}
        {#if section === 'access' || section === 'detection'}
          <p class="text-xs font-medium">Selected {selectedLabels[section]}</p>
        {/if}
        <ul aria-label={`Selected ${selectedLabels[section]}`} class="divide-y divide-line-2 rounded-md border border-line-2">
        {#each entries as entry, index (`${entry.id}:${index}`)}
          <li class="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs">
            <span class="break-words">{entry.id} · {entry.version}</span>
            <button type="button" class={button} aria-label={`Remove ${entry.id} ${entry.version} from ${section === 'access' || section === 'detection' ? `${section} draft` : 'draft'}`}
              onclick={() => { void remove(section, entry); }}>Remove</button>
          </li>
        {/each}
        </ul>
      {/if}
    {/each}
    <form class="flex flex-wrap items-end gap-2" onsubmit={event => { event.preventDefault(); void load(); }}>
      <label class="min-w-0 flex-1 space-y-1">
        <span class="text-xs font-medium">Search {collectionName}</span>
        <input type="search" bind:this={searchInput} bind:value={search} maxlength="64" class="w-full rounded-md border border-line-2 bg-background-1 px-2.5 py-1.5 text-sm" />
      </label>
      <button type="submit" class={button}>Search</button>
    </form>
    {#if problem}<p role="alert" class="text-xs text-destructive-text">{problem}</p>{/if}
    {#if busy}<p role="status" class="text-xs text-muted-foreground-1">Loading {collectionName}…</p>{/if}
    {#if catalog && entries.length === 0 && !busy}<p class="text-xs text-muted-foreground-1">No {collectionName} match this search.</p>{/if}
    {#if entries.length}
      <ul class="divide-y divide-line-2 rounded-md border border-line-2">
        {#each entries as entry (rowKey(entry))}
          <li class="flex flex-wrap items-center justify-between gap-x-3 gap-y-1 px-3 py-2">
            <div class="min-w-0 flex-1 space-y-0.5">
              <p class="break-words text-sm font-medium">{entry.metadata.name}</p>
              <p class="break-words text-xs text-muted-foreground-1">{entry.metadata.id} · {entry.metadata.version}{entry.entryKind ? ` · ${entryKinds[entry.entryKind]}` : ''}{entry.metadata.status === 'deprecated' ? ' · Deprecated' : ''}</p>
            </div>
            <button type="button" class={button} aria-label={`Inspect ${entry.metadata.name} ${entry.metadata.version}`}
              onclick={event => inspect(entry, event.currentTarget)}>
              {inspecting === rowKey(entry) ? 'Opening…' : 'Inspect'}
            </button>
          </li>
        {/each}
      </ul>
    {/if}
    {#if cursor}
      <button type="button" class={button} disabled={busy} onclick={() => { if (cursor) void load(cursor); }}>More {collectionName}</button>
    {/if}
    {#if detail}
      <section aria-labelledby={`${id}-entry`} class="min-w-0 space-y-3 rounded-md border border-line-2 p-3">
        <div class="flex flex-wrap items-start justify-between gap-2">
          <div class="min-w-0">
            <h3 bind:this={detailTitle} tabindex="-1" id={`${id}-entry`} class="break-words text-sm font-medium">{detail.metadata.name} {detail.metadata.version}</h3>
            <p class="break-words text-xs text-muted-foreground-1">{detail.metadata.publisher} · {detail.metadata.license}</p>
          </div>
          <button type="button" class={button} onclick={closeDetail}>Close details</button>
        </div>
        {#if detail.metadata.description}<p class="whitespace-pre-wrap break-words text-xs">{detail.metadata.description}</p>{/if}
        {#if detail.metadata.status_reason}<p class="break-words text-xs text-muted-foreground-1">{detail.metadata.status_reason}</p>{/if}
        {#if 'files' in detail}
          <div class="space-y-1">
            <label for={`${id}-file`} class="block text-xs font-medium">Skill file</label>
            <select id={`${id}-file`} bind:value={selectedFile} class="block max-w-full rounded-md border border-line-2 bg-background-1 p-1.5 text-xs">
              {#each Object.keys(detail.files).sort() as path (path)}<option value={path}>{path}</option>{/each}
            </select>
          </div>
          <textarea readonly aria-label="Skill file contents" value={detail.files[selectedFile]} rows="8"
            class="block w-full resize-y rounded-md bg-muted p-2 font-mono text-xs"></textarea>
        {:else if 'parameters' in detail}
          <textarea readonly aria-label="Rule definition" value={JSON.stringify(detail.definition, null, 2)} rows="8"
            class="block w-full resize-y rounded-md bg-muted p-2 font-mono text-xs"></textarea>
          {#if current && current.version !== detail.selection.version}
            <p class="text-xs text-muted-foreground-1">Draft version {current.version}. The replacement starts with its published defaults.</p>
          {/if}
          <EnvironmentRuleCatalogInputs {detail} initial={currentRuleInput} selected={sameSelection}
            stale={!!savedRule && !matchesCatalogPin(catalogSelector(savedRule).expected_catalog, detail.selection)}
            onstage={values => { if (detail && 'parameters' in detail) stageRule(detail, values); }} />
        {:else}
          <EnvironmentMcpCatalogInputs {detail} initial={currentMcpInput} selected={!!current}
            onstage={input => { if (detail) stage(detail.selection, input); }} />
        {/if}
        {#if 'files' in detail}
          {#if current && current.version !== detail.selection.version}
            <p class="text-xs text-muted-foreground-1">Draft version {current.version}</p>
          {/if}
          <button type="button" class="rounded-md bg-primary px-2.5 py-1.5 text-xs font-medium text-primary-foreground hover:bg-primary-hover disabled:opacity-50"
            disabled={sameSelection} onclick={() => { if (detail) stage(detail.selection); }}>
            {sameSelection ? 'Selected in draft' : current ? 'Update draft selection' : `Add ${itemName} to draft`}
          </button>
        {/if}
      </section>
    {/if}
    {#if notice}<p role="status" class="text-xs text-primary">{notice}</p>{/if}
  </section>
</details>
