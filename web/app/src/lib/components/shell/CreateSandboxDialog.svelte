<script lang="ts">
  import { vmStore } from '../../stores/vms.svelte.ts';
  import { tabStore } from '../../stores/tabs.svelte.ts';
  import Modal from './Modal.svelte';
  import EnvironmentPicker from './EnvironmentPicker.svelte';
  import EnvironmentEditor from './EnvironmentEditor.svelte';
  import { tick } from 'svelte';
  import { ImageSurface, type EnvironmentListItem, type EnvironmentRevisionReference, type ImageInfo } from '@capsem/sdk';
  import { getImages } from '../../api';
  import { selectedSessionImage, sessionCreateRequest } from '../../models/session-create';
  import { sessionActionError } from '../../models/session-action-error';
  import { imageInterfaceLabel } from '../../models/image-launch';

  // Mirrors the service's defaults for a session created without explicit resources.
  const DEFAULT_RAM_MB = 12288;
  const DEFAULT_CPUS = 4;

  let name = $state('');
  let ramMb = $state(DEFAULT_RAM_MB);
  let cpus = $state(DEFAULT_CPUS);
  let error = $state<string | null>(null);
  let creating = $state(false);
  let images = $state<ImageInfo[]>([]);
  let imageName = $state('');
  let imagesLoading = $state(false);
  let imagesError = $state<string | null>(null);
  let catalogRefresh = $state(0);
  let savedMode = $state(false);
  let browsingEnvironments = $state(false);
  let selectedEnvironment = $state<EnvironmentListItem | null>(null);
  let editor = $state<{ selection: EnvironmentRevisionReference | null } | null>(null);
  let libraryRefresh = $state(0);
  let nameInput: HTMLInputElement;
  let opener: HTMLElement | null = null;
  let selectedImage = $derived(images.find(image => image.name === imageName) ?? null);

  $effect(() => {
    if (!vmStore.showCreateModal) return;
    imageName = vmStore.createImageName;
    const initiallySaved = vmStore.createFromEnvironment;
    savedMode = initiallySaved;
    browsingEnvironments = initiallySaved;
    if (document.activeElement instanceof HTMLElement) opener = document.activeElement;
  });

  $effect(() => {
    if (!vmStore.showCreateModal || savedMode) return;
    const refresh = catalogRefresh > 0;
    const controller = new AbortController();
    imagesLoading = true;
    imagesError = null;
    void getImages(controller.signal, refresh).then(result => {
      if (!controller.signal.aborted) images = result.images;
    }).catch((e: unknown) => {
      if (!controller.signal.aborted) imagesError = sessionActionError(e);
    }).finally(() => {
      if (!controller.signal.aborted) imagesLoading = false;
    });
    return () => controller.abort();
  });

  function close(restoreFocus = true) {
    if (creating || editor) return;
    vmStore.closeCreateModal();
    name = '';
    ramMb = DEFAULT_RAM_MB;
    cpus = DEFAULT_CPUS;
    error = null;
    images = [];
    imageName = '';
    imagesError = null;
    imagesLoading = false;
    savedMode = false;
    browsingEnvironments = false;
    selectedEnvironment = null;
    const trigger = opener;
    opener = null;
    if (restoreFocus && trigger) void tick().then(() => trigger.focus());
  }

  function ownEnter(event: KeyboardEvent) {
    if (event.key === 'Enter') event.stopPropagation();
  }

  function selectEnvironment(item: EnvironmentListItem) {
    if (!item.summary) return;
    selectedEnvironment = item;
    browsingEnvironments = false;
    void tick().then(() => nameInput.focus());
  }

  async function handleSubmit() {
    if (editor || creating || (savedMode ? !selectedEnvironment : imagesLoading)) return;
    error = null;
    const trimmedName = name.trim();
    if (!trimmedName) {
      error = 'Name is required';
      return;
    }
    creating = true;
    try {
      if (!savedMode && imageName && imagesError) throw new Error('Refresh the image catalog before creating this session.');
      const image = savedMode ? null : selectedSessionImage(images, imageName);
      const environment = savedMode ? selectedEnvironment?.environment : undefined;
      const followImageUpdates = savedMode && selectedEnvironment?.summary?.image?.auto_update != null;
      const { id, name: finalName } = await vmStore.provision(sessionCreateRequest(trimmedName, ramMb, cpus, image, environment, followImageUpdates));
      tabStore.openVM(id, finalName, image ? (image.surface === ImageSurface.XPRA ? 'ui' : 'terminal') : undefined);
      creating = false;
      close(false);
    } catch (e: unknown) {
      error = sessionActionError(e);
    } finally {
      creating = false;
    }
  }
</script>

<Modal
  open={vmStore.showCreateModal}
  title="Customize session"
  confirmLabel={creating ? 'Creating...' : 'Create'}
  onconfirm={handleSubmit}
  oncancel={close}
  disabled={!!editor || creating || (savedMode ? !selectedEnvironment : imagesLoading)}
>
  <div class="space-y-4 py-2">
    {#if error}
      <div role="alert" class="p-3 rounded-lg bg-destructive/10 border border-destructive/20 text-destructive text-sm">
        {error}
      </div>
    {/if}

    <div class="space-y-1.5">
      <label for="sb-name" class="text-sm font-medium text-foreground">Name</label>
      <input
        id="sb-name"
        type="text"
        bind:this={nameInput}
        bind:value={name}
        placeholder="coding-agent"
        class="w-full px-3 py-2 rounded-lg bg-background-1 border border-line-2 focus:border-primary focus:ring-2 focus:ring-primary/20 outline-hidden transition-all text-sm text-foreground"
        disabled={creating}
      />
    </div>

    {#if savedMode}
      <div class="space-y-2">
        {#if selectedEnvironment?.summary}
          <div class="rounded-lg border border-line-2 p-3">
            <p class="text-sm font-medium text-foreground">{selectedEnvironment.summary.name}</p>
            <p class="text-xs text-muted-foreground-1 break-all">Revision {selectedEnvironment.environment.revision_id}</p>
            {#if selectedEnvironment.summary.image?.auto_update}
              <p class="text-xs text-muted-foreground-1">Automatic image updates through {selectedEnvironment.summary.image.auto_update.max_version}</p>
            {/if}
          </div>
          {#if !browsingEnvironments}
            <button type="button" class="text-xs text-primary hover:underline disabled:opacity-50" disabled={creating}
              onkeydown={ownEnter} onclick={() => { browsingEnvironments = true; }}>Change environment</button>
          {/if}
        {/if}
        {#if browsingEnvironments}
          <EnvironmentPicker onselect={selectEnvironment} disabled={creating} refreshVersion={libraryRefresh}
            onedit={(selection) => { editor = { selection }; }} />
        {/if}
        <button type="button" class="text-xs text-primary hover:underline disabled:opacity-50" disabled={creating}
          onkeydown={ownEnter} onclick={() => { savedMode = false; browsingEnvironments = false; }}>Use an image instead</button>
      </div>
    {:else}
    <div class="space-y-1.5">
      <label for="sb-image" class="text-sm font-medium text-foreground">Image</label>
      <select id="sb-image" bind:value={imageName} disabled={creating || imagesLoading}
        class="w-full px-3 py-2 rounded-lg bg-background-1 border border-line-2 focus:border-primary outline-hidden text-sm text-foreground">
        <option value="">Plain VM</option>
        {#each images as image (image.name)}
          <option value={image.name} disabled={!image.image}>{image.name}{image.image ? '' : ' — incompatible architecture/runtime'}</option>
        {/each}
      </select>
      {#if imagesLoading}
        <p class="text-xs text-muted-foreground-1" role="status">Loading image catalog...</p>
      {:else if imagesError}
        <p class="text-xs text-destructive break-words" role="alert">{imagesError}</p>
      {:else if selectedImage}
        <p class="text-xs text-muted-foreground-1">{selectedImage.description}</p>
        {#if imageInterfaceLabel(selectedImage)}
          <p class="text-xs text-muted-foreground-1">{imageInterfaceLabel(selectedImage)} app</p>
        {/if}
      {:else if imageName}
        <p class="text-xs text-destructive" role="alert">The selected image is no longer available. Refresh the catalog or choose another image.</p>
      {:else}
        <p class="text-xs text-muted-foreground-1">Uses the service's default environment.</p>
      {/if}
      <button type="button" class="text-xs text-primary hover:underline disabled:opacity-50"
        disabled={creating || imagesLoading} onclick={() => { catalogRefresh++; }}>
        {imagesError ? 'Retry image catalog' : 'Refresh image catalog'}
      </button>
      <button type="button" class="ms-3 text-xs text-primary hover:underline disabled:opacity-50" disabled={creating}
        onkeydown={ownEnter} onclick={() => { savedMode = true; browsingEnvironments = true; }}>Use a saved environment</button>
    </div>
    {/if}

    <div class="grid grid-cols-2 gap-4">
      <div class="space-y-1.5">
        <label for="sb-ram" class="text-sm font-medium text-foreground">RAM (MB)</label>
        <select
          id="sb-ram"
          bind:value={ramMb}
          class="w-full px-3 py-2 rounded-lg bg-background-1 border border-line-2 focus:border-primary outline-hidden text-sm text-foreground"
          disabled={creating}
        >
          <option value={1024}>1024 MB (1 GB)</option>
          <option value={2048}>2048 MB (2 GB)</option>
          <option value={4096}>4096 MB (4 GB)</option>
          <option value={8192}>8192 MB (8 GB)</option>
          <option value={12288}>12288 MB (12 GB)</option>
          <option value={16384}>16384 MB (16 GB)</option>
        </select>
      </div>

      <div class="space-y-1.5">
        <label for="sb-cpus" class="text-sm font-medium text-foreground">CPUs</label>
        <select
          id="sb-cpus"
          bind:value={cpus}
          class="w-full px-3 py-2 rounded-lg bg-background-1 border border-line-2 focus:border-primary outline-hidden text-sm text-foreground"
          disabled={creating}
        >
          <option value={1}>1 CPU</option>
          <option value={2}>2 CPUs</option>
          <option value={4}>4 CPUs</option>
          <option value={8}>8 CPUs</option>
        </select>
      </div>
    </div>
  </div>
</Modal>
{#if editor}
  <EnvironmentEditor selection={editor.selection} onclose={() => { editor = null; }} onsaved={() => libraryRefresh++} />
{/if}
