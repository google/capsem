// Guard the real semantic inputs. UI qualification measures numeric contrast
// from rendered light/dark colors rather than unrelated palette constants.
import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';

it.each([
  'settings/PluginSection',
  'shell/EnvironmentMcpPermissions',
  'views/SandboxMcpView',
])('%s uses neutral-surface error text rather than button foreground', view => {
  const source = readFileSync(new URL(`../components/${view}.svelte`, import.meta.url), 'utf8');
  expect(source).toContain('text-destructive-text');
  expect(source).not.toContain('text-destructive-foreground');
});

it('uses the owned error text token for settings load failures', () => {
  const source = readFileSync(new URL('../components/shell/SettingsPage.svelte', import.meta.url), 'utf8');
  expect(source).toContain('text-destructive-text');
  expect(source).not.toContain('text-destructive-foreground');
});

it('tells the browser which scheme to draw form controls in', () => {
  const css = readFileSync(new URL('../../styles/global.css', import.meta.url), 'utf8');
  expect(css).toMatch(/:root \{\s*color-scheme: light;/);
  expect(css).toMatch(/\.dark \{\s*color-scheme: dark;/);
  expect(css).toMatch(/iframe \{\s*color-scheme: normal;/);
});
