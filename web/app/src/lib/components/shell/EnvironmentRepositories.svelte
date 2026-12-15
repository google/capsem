<script lang="ts">
  import { repositoryDraft, savedRepositoryCommit, stageRepository, type RepositorySelection, type SavedRepository } from '../../models/environment-repositories';
  import { sessionActionError } from '../../models/session-action-error';

  let { value = $bindable(), saved = [], hasImage }: { value: string; saved?: SavedRepository[]; hasImage: boolean } = $props();
  const id = $props.id();
  const input = 'w-full rounded-md border border-line-2 bg-background-1 px-2.5 py-1.5 text-sm text-foreground';
  const button = 'rounded-md border border-line-2 px-2.5 py-1.5 text-sm';
  let repositories = $derived(repositoryDraft(value));
  let previous = $state.raw<RepositorySelection>();
  let editing = $state<RepositorySelection | null>(null);
  let error = $state<string | null>(null);

  function open(repository: RepositorySelection | undefined) {
    previous = repository;
    editing = repository ? { ...repository } : { url: '', ref: '', destination: '' };
    error = null;
  }

  function stage(remove = false) {
    if (!editing) return;
    try {
      value = stageRepository(value, remove && previous ? { previous } : { previous, next: { ...editing }, hasImage });
      editing = null;
    } catch (reason) {
      error = sessionActionError(reason);
    }
  }
</script>

<details class="rounded-lg border border-line-2">
  <summary class="cursor-pointer px-3 py-2 text-sm font-medium">Repositories</summary>
  <div class="space-y-3 p-3 pt-0">
    {#if repositories}
      {#each repositories as repository}
        {@const commit = savedRepositoryCommit(repository, saved)}
        <div class="flex items-start justify-between gap-2 rounded-md border border-line-2 p-2">
          <div class="min-w-0 space-y-1 break-all text-xs text-muted-foreground-1">
            <p class="font-mono text-sm text-foreground">{repository.destination}</p>
            <p>{repository.url}</p>
            <p>Git ref <code>{repository.ref}</code></p>
            {#if commit}<p>Saved commit <code>{commit}</code></p>{:else}<p>Commit resolves when saved</p>{/if}
          </div>
          <button type="button" class={button} aria-label={`Edit repository ${repository.destination}`} onclick={() => open(repository)}>Edit</button>
        </div>
      {/each}
      {#if editing}
        <form class="space-y-2 rounded-md border border-line-2 p-2" onsubmit={event => { event.preventDefault(); stage(); }}>
          <div>
            <label for={`${id}-url`} class="text-xs">Repository HTTPS URL</label>
            <input id={`${id}-url`} class={input} type="url" bind:value={editing.url} required autocomplete="off" spellcheck="false" />
          </div>
          <div>
            <label for={`${id}-ref`} class="text-xs">Git ref</label>
            <input id={`${id}-ref`} class={`${input} font-mono`} bind:value={editing.ref} placeholder="refs/heads/main" required autocomplete="off" spellcheck="false" />
          </div>
          <div>
            <label for={`${id}-destination`} class="text-xs">Destination relative to /workspace</label>
            <input id={`${id}-destination`} class={`${input} font-mono`} bind:value={editing.destination} required autocomplete="off" spellcheck="false" />
          </div>
          {#if error}<p role="alert" class="text-xs text-destructive-text">{error}</p>{/if}
          <div class="flex flex-wrap gap-2">
            <button type="submit" class={`${button} text-primary disabled:opacity-50`} disabled={!hasImage}>Stage repository</button>
            {#if previous}<button type="button" class={`${button} text-destructive-text`} onclick={() => stage(true)}>Remove repository from draft</button>{/if}
            <button type="button" class={button} onclick={() => editing = null}>Cancel repository edit</button>
          </div>
        </form>
      {:else}
        <button type="button" class={button} onclick={() => open(undefined)}>Add repository</button>
      {/if}
      {#if !hasImage}<p class="text-xs text-muted-foreground-1">Choose an image before staging a repository.</p>{/if}
    {:else}
      <p class="text-xs text-destructive-text">Correct the repository definitions JSON to edit them here.</p>
    {/if}
    <details class="rounded-md border border-line-2 p-2">
      <summary class="cursor-pointer text-xs font-medium">Repository definitions (JSON)</summary>
      <textarea aria-label="Repository definitions (JSON)" class={`${input} mt-2 font-mono`} bind:value rows="5" spellcheck="false"></textarea>
    </details>
  </div>
</details>
