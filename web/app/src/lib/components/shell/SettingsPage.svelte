<script lang="ts">
  import { onMount } from 'svelte';
  import type { EnvironmentRevisionReference } from '@capsem/sdk';
  import { themeStore, ACCENT_THEMES, FONT_SIZES, FONT_FAMILIES, UI_FONT_SIZES } from '../../stores/theme.svelte.ts';
  import { settingsStore } from '../../stores/settings.svelte.ts';
  import { THEME_FAMILIES, getTheme, resolveThemeKey } from '../../terminal/themes';
  import { developerStore } from '../../stores/developer.svelte';
  import SettingsSection from '../settings/SettingsSection.svelte';
  import PluginSection from '../settings/PluginSection.svelte';
  import EnvironmentEditor from './EnvironmentEditor.svelte';
  import EnvironmentPicker from './EnvironmentPicker.svelte';
  import Switch from '../settings/widgets/Switch.svelte';
  import Stack from 'phosphor-svelte/lib/Stack';
  import PuzzlePiece from 'phosphor-svelte/lib/PuzzlePiece';
  import Palette from 'phosphor-svelte/lib/Palette';
  import GearSix from 'phosphor-svelte/lib/GearSix';
  import Desktop from 'phosphor-svelte/lib/Desktop';
  import Sun from 'phosphor-svelte/lib/Sun';
  import Moon from 'phosphor-svelte/lib/Moon';
  import Export from 'phosphor-svelte/lib/Export';
  import DownloadSimple from 'phosphor-svelte/lib/DownloadSimple';

  // Live preview: resolve current terminal theme to get colors
  let previewTheme = $derived(getTheme(resolveThemeKey(themeStore.terminalTheme, themeStore.mode)));

  // Active section (panel-per-section, not scrollspy)
  let activeSection = $state('general');
  let needsSettingsModel = $derived(activeSection !== 'general' && activeSection !== 'environments');
  let environmentEditor = $state<{ selection: EnvironmentRevisionReference | null } | null>(null);
  let environmentRefresh = $state(0);

  // Dynamic sections from settings tree (UI/app preferences only).
  let dynamicSections = $derived.by(() => {
    const sections = settingsStore.model?.sections ?? [];
    return sections.filter(s =>
      s.key !== 'appearance'
      && !['ai', 'repository', 'security', 'vm', 'mcp', 'plugins', 'environments'].includes(s.key)
    );
  });

  // Active dynamic group (if sidebar selected a dynamic section)
  let activeDynamicGroup = $derived.by(() => {
    return dynamicSections.find(s => s.key === activeSection);
  });

  // Icon map for dynamic sections
  const SECTION_ICONS: Record<string, any> = {
    app: GearSix,
  };

  // Build full nav list from settings-owned sections.
  let navItems = $derived.by(() => {
    const items: { key: string; label: string; icon: any }[] = [
      { key: 'general', label: 'General', icon: GearSix },
      { key: 'appearance', label: 'Appearance', icon: Palette },
      { key: 'plugins', label: 'Plugins', icon: PuzzlePiece },
      { key: 'environments', label: 'Environments', icon: Stack },
    ];
    for (const section of dynamicSections) {
      items.push({
        key: section.key,
        label: section.name,
        icon: SECTION_ICONS[section.key] ?? GearSix,
      });
    }
    return items;
  });

  onMount(() => {
    settingsStore.load();
  });

  let importInput = $state<HTMLInputElement>(null!);
  let importMessage = $state<{ text: string; error: boolean } | null>(null);

  async function handleSave() {
    await settingsStore.save();
  }

  async function handleDiscard() {
    await settingsStore.discard();
  }

  function handleExport() {
    settingsStore.exportSettings();
  }

  async function handleImport(e: Event) {
    const input = e.target as HTMLInputElement;
    const file = input.files?.[0];
    if (!file) return;
    importMessage = null;
    try {
      const count = await settingsStore.importSettings(file);
      importMessage = count > 0
        ? { text: `${count} setting${count === 1 ? '' : 's'} staged. Review and save to apply.`, error: false }
        : { text: 'No changes -- imported settings match current values.', error: false };
    } catch (err) {
      importMessage = { text: String(err instanceof Error ? err.message : err), error: true };
    }
    input.value = '';
  }

</script>

<div class="flex h-full">
  <!-- Left nav -->
  <aside class="w-56 shrink-0 border-e border-line-2 bg-background overflow-y-auto py-4">
    <h1 class="text-xl font-bold text-foreground px-5 mb-4">Settings</h1>
    <nav class="space-y-0.5 px-3">
      {#each navItems as item (item.key)}
        <button
          type="button"
          class="w-full flex items-center gap-x-3 py-2 px-3 text-sm rounded-lg transition-colors
            {activeSection === item.key
              ? 'bg-muted text-foreground font-medium'
              : 'text-muted-foreground-1 hover:text-foreground hover:bg-muted-hover'}"
          onclick={() => activeSection = item.key}
        >
          <item.icon size={18} />
          {item.label}
        </button>
      {/each}
    </nav>
  </aside>

  <!-- Content (one panel per section) -->
  <!-- A new element for each section, so each starts at its top. -->
  {#key activeSection}
  <main class="flex-1 overflow-y-auto relative">
    {#if needsSettingsModel && settingsStore.loading && !settingsStore.model}
      <div class="flex items-center justify-center h-full">
        <div class="animate-spin size-6 border-2 border-primary border-t-transparent rounded-full"></div>
      </div>
    {:else if needsSettingsModel && settingsStore.error && !settingsStore.model}
      <div class="flex flex-col items-center justify-center h-full gap-y-4">
        <p class="text-sm text-destructive-text">{settingsStore.error}</p>
        <button
          type="button"
          class="py-2 px-4 text-sm font-medium rounded-lg bg-primary text-primary-foreground hover:bg-primary-hover transition-colors"
          onclick={() => settingsStore.load()}
        >
          Retry
        </button>
      </div>
    {:else}
    <div class="py-6 px-8">

      {#if activeSection === 'general'}
        <h2 class="text-xl font-medium text-foreground mb-6">General</h2>
        <div class="bg-card border border-card-line rounded-xl divide-y divide-card-divider">
          <div class="flex items-center justify-between gap-4 px-4 py-3">
            <label for="developer-mode" class="min-w-0">
              <span class="block text-sm font-medium text-foreground">Developer mode</span>
              <span class="block text-xs text-muted-foreground-1 mt-1">Show display diagnostics and terminal access for graphical apps.</span>
            </label>
            <Switch id="developer-mode" label="Developer mode" checked={developerStore.enabled}
              onchange={checked=>developerStore.setEnabled(checked)}/>
          </div>
          <div class="flex flex-wrap items-center justify-between gap-4 px-4 py-3">
            <p class="text-sm font-medium text-foreground">Theme</p>
            <div class="flex items-center gap-1" role="group" aria-label="Theme">
              {#each ['dark', 'light', 'auto'] as mode}
                <button type="button" aria-pressed={themeStore.modePref === mode}
                  class="rounded-md border border-line-2 px-3 py-1.5 text-xs text-foreground hover:bg-muted-hover"
                  class:bg-muted={themeStore.modePref === mode}
                  onclick={() => themeStore.setMode(mode as 'dark' | 'light' | 'auto')}>
                  {mode === 'dark' ? 'Dark' : mode === 'light' ? 'Light' : 'Auto'}
                </button>
              {/each}
            </div>
            <button type="button" class="text-xs text-primary hover:underline" onclick={() => activeSection = 'appearance'}>
              More appearance <span aria-hidden="true">→</span>
            </button>
          </div>
        </div>
      {:else if activeSection === 'appearance'}
        <!-- ===== Appearance (custom, not from backend tree) ===== -->
        <h2 class="text-xl font-medium text-foreground mb-6">Appearance</h2>

        <!-- Interface -->
        <h3 class="text-xs font-semibold text-foreground uppercase tracking-wider mb-2">Interface</h3>
        <div class="bg-card border border-card-line rounded-xl divide-y divide-card-divider mb-6">
          <!-- Mode -->
          <div class="flex items-center justify-between p-4">
            <div>
              <p class="text-sm font-medium text-foreground">Mode</p>
              <p class="text-xs text-muted-foreground-1 mt-0.5">Light, dark, or follow system preference</p>
            </div>
            <div class="flex items-center gap-x-1">
              <button
                type="button"
                class="py-2 px-3 inline-flex items-center gap-x-1.5 text-sm font-medium rounded-lg border
                  {themeStore.modePref === 'auto'
                    ? 'bg-primary border-primary-line text-primary-foreground'
                    : 'bg-layer border-layer-line text-layer-foreground hover:bg-layer-hover'}"
                onclick={() => themeStore.setMode('auto')}
              >
                <Desktop size={16} />
                Auto
              </button>
              <button
                type="button"
                class="py-2 px-3 inline-flex items-center gap-x-1.5 text-sm font-medium rounded-lg border
                  {themeStore.modePref === 'light'
                    ? 'bg-primary border-primary-line text-primary-foreground'
                    : 'bg-layer border-layer-line text-layer-foreground hover:bg-layer-hover'}"
                onclick={() => themeStore.setMode('light')}
              >
                <Sun size={16} />
                Light
              </button>
              <button
                type="button"
                class="py-2 px-3 inline-flex items-center gap-x-1.5 text-sm font-medium rounded-lg border
                  {themeStore.modePref === 'dark'
                    ? 'bg-primary border-primary-line text-primary-foreground'
                    : 'bg-layer border-layer-line text-layer-foreground hover:bg-layer-hover'}"
                onclick={() => themeStore.setMode('dark')}
              >
                <Moon size={16} />
                Dark
              </button>
            </div>
          </div>

          <!-- UI Accent -->
          <div class="flex items-center justify-between p-4">
            <div>
              <p class="text-sm font-medium text-foreground">Accent</p>
              <p class="text-xs text-muted-foreground-1 mt-0.5">Color accent for the interface chrome</p>
            </div>
            <div class="flex items-center gap-x-2">
              {#each ACCENT_THEMES as theme (theme.value)}
                <button
                  type="button"
                  class="size-6 rounded-full border-2 transition-transform
                    {themeStore.accentTheme === theme.value
                      ? 'border-foreground scale-110'
                      : 'border-transparent hover:scale-110'}"
                  style="background-color: {theme.color}"
                  title={theme.label}
                  onclick={() => themeStore.setAccentTheme(theme.value)}
                ></button>
              {/each}
            </div>
          </div>

          <!-- UI Font Size -->
          <div class="flex items-center justify-between p-4">
            <div>
              <p class="text-sm font-medium text-foreground">UI Size</p>
              <p class="text-xs text-muted-foreground-1 mt-0.5">Base font size for the interface</p>
            </div>
            <select
              class="py-2 px-3 text-sm rounded-lg border border-line-2 bg-layer text-foreground focus:outline-hidden focus:border-primary"
              value={themeStore.uiFontSize}
              onchange={(e) => themeStore.setUiFontSize(Number((e.target as HTMLSelectElement).value))}
            >
              {#each UI_FONT_SIZES as size (size)}
                <option value={size}>{size}px</option>
              {/each}
            </select>
          </div>
        </div>

        <!-- Terminal -->
        <h3 class="text-xs font-semibold text-foreground uppercase tracking-wider mb-2">Terminal</h3>
        <div class="bg-card border border-card-line rounded-xl divide-y divide-card-divider mb-6">
          <!-- Live preview -->
          <div class="p-4">
            <div
              class="rounded-lg overflow-hidden border border-line-2"
              style="background-color: {previewTheme.background}; font-family: {themeStore.fontFamily}; font-size: {themeStore.fontSize}px; line-height: 1.3;"
            >
              <div class="px-3 py-2.5 select-none">
                <span style="color: {previewTheme.blue}; font-weight: bold;">capsem</span><span style="color: {previewTheme.foreground};">:</span><span style="color: {previewTheme.cyan};">~/project</span><span style="color: {previewTheme.foreground};">$ </span><span style="color: {previewTheme.foreground};">ls -la</span>
                <br>
                <span style="color: {previewTheme.green};">drwxr-xr-x</span><span style="color: {previewTheme.foreground};">  5 user user 160 Apr 10 </span><span style="color: {previewTheme.blue};">src/</span>
                <br>
                <span style="color: {previewTheme.foreground};">-rw-r--r--  1 user user  42 Apr 10 </span><span style="color: {previewTheme.foreground};">Cargo.toml</span>
                <br>
                <span style="color: {previewTheme.yellow};">-rwxr-xr-x</span><span style="color: {previewTheme.foreground};">  1 user user 8.2K Apr 10 </span><span style="color: {previewTheme.green};">build.sh</span>
                <br>
                <span style="color: {previewTheme.red};">error</span><span style="color: {previewTheme.foreground};">: </span><span style="color: {previewTheme.magenta};">permission denied</span>
                <br>
                <span style="color: {previewTheme.blue}; font-weight: bold;">capsem</span><span style="color: {previewTheme.foreground};">:</span><span style="color: {previewTheme.cyan};">~/project</span><span style="color: {previewTheme.foreground};">$ </span><span style="color: {previewTheme.cursor}; opacity: 0.7;">|</span>
              </div>
            </div>
          </div>

          <!-- Terminal theme grid -->
          <div class="p-4">
            <div class="flex items-center justify-between mb-3">
              <div>
                <p class="text-sm font-medium text-foreground">Color Scheme</p>
                <p class="text-xs text-muted-foreground-1 mt-0.5">Auto-adapts to light and dark mode</p>
              </div>
            </div>
            <div class="grid grid-cols-3 gap-2">
              {#each THEME_FAMILIES as family (family.name)}
                <button
                  type="button"
                  class="flex items-center gap-x-2.5 py-2 px-3 rounded-lg border text-sm transition-colors
                    {themeStore.terminalTheme === family.name
                      ? 'border-primary bg-primary/5 text-foreground font-medium'
                      : 'border-line-2 bg-layer text-muted-foreground-1 hover:text-foreground hover:border-line-3'}"
                  onclick={() => themeStore.setTerminalTheme(family.name)}
                >
                  <span class="flex gap-px shrink-0">
                    {#each family.colors as color}
                      <span class="w-2.5 h-4 first:rounded-l last:rounded-r" style="background-color: {color}"></span>
                    {/each}
                  </span>
                  <span class="truncate">{family.label}</span>
                </button>
              {/each}
            </div>
          </div>

          <!-- Font family -->
          <div class="flex items-center justify-between p-4">
            <div>
              <p class="text-sm font-medium text-foreground">Font</p>
              <p class="text-xs text-muted-foreground-1 mt-0.5">Monospace font for terminal emulators</p>
            </div>
            <select
              class="py-2 px-3 text-sm rounded-lg border border-line-2 bg-layer text-foreground focus:outline-hidden focus:border-primary min-w-48"
              value={themeStore.fontFamily}
              onchange={(e) => themeStore.setFontFamily((e.target as HTMLSelectElement).value)}
            >
              {#each FONT_FAMILIES as font (font.value)}
                <option value={font.value} style="font-family: {font.value}">{font.label}</option>
              {/each}
            </select>
          </div>

          <!-- Font size -->
          <div class="flex items-center justify-between p-4">
            <div>
              <p class="text-sm font-medium text-foreground">Font Size</p>
              <p class="text-xs text-muted-foreground-1 mt-0.5">Font size in pixels</p>
            </div>
            <select
              class="py-2 px-3 text-sm rounded-lg border border-line-2 bg-layer text-foreground focus:outline-hidden focus:border-primary"
              value={themeStore.fontSize}
              onchange={(e) => themeStore.setFontSize(Number((e.target as HTMLSelectElement).value))}
            >
              {#each FONT_SIZES as size (size)}
                <option value={size}>{size}px</option>
              {/each}
            </select>
          </div>
        </div>

      {:else if activeSection === 'plugins'}
        <PluginSection />
      {:else if activeSection === 'environments'}
        <section class="max-w-3xl space-y-4" aria-labelledby="settings-environments-title">
          <div>
            <h2 id="settings-environments-title" class="text-xl font-medium text-foreground">Saved environments</h2>
            <p class="mt-1 text-sm text-muted-foreground-1">Edit MCP servers and permissions in an environment. A running sandbox’s MCP view shows its live servers and tools.</p>
          </div>
          <EnvironmentPicker refreshVersion={environmentRefresh} onedit={selection => { environmentEditor = { selection }; }} />
        </section>
      {:else if activeDynamicGroup}
        <!-- ===== Dynamic section from settings tree ===== -->
        <SettingsSection group={activeDynamicGroup} />
      {/if}
    </div>

    <!-- Dirty bar (sticky at bottom) -->
    {#if settingsStore.isDirty}
      <div class="sticky bottom-0 bg-background border-t border-line-2 px-6 py-3 flex items-center justify-end gap-x-3 shadow-lg">
        <span class="text-xs text-muted-foreground-1 mr-auto">
          {settingsStore.model?.pendingChanges.size ?? 0} unsaved change{(settingsStore.model?.pendingChanges.size ?? 0) === 1 ? '' : 's'}
        </span>
        <button
          type="button"
          class="py-2 px-4 text-sm font-medium rounded-lg border border-line-2 bg-layer text-foreground hover:bg-layer-hover transition-colors"
          onclick={handleDiscard}
        >
          Discard
        </button>
        <button
          type="button"
          class="py-2 px-4 text-sm font-medium rounded-lg bg-primary text-primary-foreground hover:bg-primary-hover transition-colors"
          onclick={handleSave}
        >
          Save
        </button>
      </div>
    {/if}
    {/if}
  </main>
  {/key}
</div>

{#if environmentEditor}
  <EnvironmentEditor selection={environmentEditor.selection}
    onclose={() => { environmentEditor = null; }} onsaved={() => environmentRefresh++} />
{/if}
