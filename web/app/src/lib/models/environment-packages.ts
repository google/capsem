import { EnvironmentDraftSchema } from '@capsem/sdk';
import type { SettingsGroup, SettingsNode } from '../types/settings';

const registryGroupKey = 'security.services.registry';

export interface PackageRegistryOption {
  id: string;
  name: string;
  domains: string[];
}

function findRegistryGroup(nodes: SettingsNode[]): SettingsGroup | undefined {
  for (const node of nodes) {
    if (node.kind !== 'group') continue;
    if (node.key === registryGroupKey) return node;
    const child = findRegistryGroup(node.children);
    if (child) return child;
  }
}

export function packageRegistryOptions(tree: SettingsNode[]): PackageRegistryOption[] {
  const options: PackageRegistryOption[] = [];
  for (const group of findRegistryGroup(tree)?.children ?? []) {
    if (group.kind !== 'group' || !group.key.startsWith(`${registryGroupKey}.`)) continue;
    const id = group.key.slice(registryGroupKey.length + 1);
    if (!/^[a-z0-9_-]{1,64}$/.test(id)) continue;
    const leaf = group.children.find(node => node.kind === 'leaf' && node.id === `${group.key}.allow`);
    if (leaf?.kind !== 'leaf' || leaf.setting_type !== 'bool') continue;
    const domains = leaf.metadata.domains;
    const readRule = leaf.metadata.rules?.default;
    if (!domains?.length || !readRule?.get || readRule.path != null) continue;
    options.push({ id, name: group.name, domains: readRule.domains?.length ? readRule.domains : domains });
  }
  return options;
}

export function packageAccessDraft(value: string) {
  try {
    const result = EnvironmentDraftSchema.safeParse({ name: 'packages', packages: JSON.parse(value) });
    return result.success ? result.data.packages ?? {} : null;
  } catch {
    return null;
  }
}

export type PackageAccessChange = { enabled: boolean } | { registry: string; selected: boolean };

export function stagePackageAccess(value: string, change: PackageAccessChange): string {
  const draft = packageAccessDraft(value);
  if (!draft) throw new Error('Check the package access JSON.');
  if ('enabled' in change) return JSON.stringify({ ...draft, allows_package_manager: change.enabled }, null, 2);
  const registries = draft.registries ?? [];
  if (change.selected === registries.includes(change.registry)) return value;
  const staged = change.selected ? [...registries, change.registry] : registries.filter(id => id !== change.registry);
  return JSON.stringify({ ...draft, registries: staged }, null, 2);
}
