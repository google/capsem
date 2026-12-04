import { describe, expect, it } from 'vitest';
import { editableFields, environmentChanges, reviewedDraft } from '../models/environment-editor';
import { packageRegistryOptions, stagePackageAccess } from '../models/environment-packages';
import type { SettingsGroup, SettingsLeaf } from '../types/settings';

const group = (key: string, name: string, children: SettingsGroup['children']): SettingsGroup => ({
  kind: 'group', key, name, children, enabled: true, collapsed: false,
});

function setting(id: string, path: string | null = null): SettingsLeaf {
  return { kind: 'leaf', id, name: id, description: '', category: '', setting_type: 'bool', default_value: false,
    effective_value: false, source: 'default', modified: null, corp_locked: false, enabled_by: null, enabled: true,
    metadata: { choices: [], min: null, max: null, domains: ['registry.example'], rules: {
      default: { get: true, path, domains: ['packages.example'], post: false, put: false, delete: false, other: false },
    } } };
}

describe('package registry access in the environment editor', () => {
  it('uses the built-in definitions and the actual reviewed read domains', () => {
    const registry = 'security.services.registry';
    const tree = [group('security.services', 'Services', [group(registry, 'Package Registries', [
      group(`${registry}.example`, 'Example', [setting(`${registry}.example.allow`)]),
      group(`${registry}.path_only`, 'Path only', [setting(`${registry}.path_only.allow`, '/slice')]),
      group('custom.registry', 'Unreviewed', [setting('custom.registry.allow')]),
    ])])];
    expect(packageRegistryOptions(tree)).toEqual([{ id: 'example', name: 'Example', domains: ['packages.example'] }]);
  });

  it('preserves configured registries when disabled and reviews changes only in Package access', () => {
    const fields = editableFields();
    fields.name = 'example';
    fields.sections.packages = '{"allows_package_manager":true,"registries":["debian"]}';
    const before = reviewedDraft(fields);
    fields.sections.packages = stagePackageAccess(fields.sections.packages, { enabled: false });
    expect(reviewedDraft(fields).packages).toEqual({ allows_package_manager: false, registries: ['debian'] });
    fields.sections.packages = stagePackageAccess(fields.sections.packages, { enabled: true });
    fields.sections.packages = stagePackageAccess(fields.sections.packages, { registry: 'npm', selected: true });
    expect(reviewedDraft(fields).packages).toEqual({ allows_package_manager: true, registries: ['debian', 'npm'] });
    expect(environmentChanges(before, reviewedDraft(fields))).toMatchObject([{ label: 'Package access' }]);
  });

  it('removes an obsolete selection and keeps invalid advanced input visible', () => {
    const changed = stagePackageAccess('{"registries":["old","npm"]}', { registry: 'old', selected: false });
    expect(JSON.parse(changed)).toEqual({ registries: ['npm'] });
    expect(() => stagePackageAccess('{', { enabled: true })).toThrow('Check the package access JSON');
  });
});
