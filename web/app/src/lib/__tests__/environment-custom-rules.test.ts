import { DetectionLevel, EnvironmentCapabilityDecision } from '@capsem/sdk';
import { describe, expect, it } from 'vitest';
import { customEnvironmentRules, stageCustomEnvironmentRule } from '../models/environment-custom-rules';
import { editableFields, environmentChanges, reviewedDraft } from '../models/environment-editor';

const accessRule = {
  name: 'Ask before visiting documentation', match: 'http.host == "docs.example.com"',
  action: EnvironmentCapabilityDecision.ASK, enabled: true, priority: 42,
};
const detectionRule = {
  name: 'Record documentation visits', match: accessRule.match, level: DetectionLevel.LOW, enabled: false,
};

describe('custom environment rule editing', () => {
  it('stages separate typed access and detection changes for the environment review', () => {
    const fields = editableFields();
    fields.name = 'Documentation';
    const before = reviewedDraft(fields);
    fields.sections.access = stageCustomEnvironmentRule(fields.sections.access, 'access', undefined, { id: 'documentation', rule: accessRule });
    fields.sections.detection = stageCustomEnvironmentRule(fields.sections.detection, 'detection', undefined, { id: 'documentation', rule: detectionRule });
    const after = reviewedDraft(fields);
    expect(after.access?.custom).toEqual({ documentation: accessRule });
    expect(after.detection?.custom).toEqual({ documentation: detectionRule });
    expect(environmentChanges(before, after).map(change => change.label)).toEqual(['Access rules', 'Detection rules']);
  });

  it('edits, renames and removes one rule while preserving other rules and preset parameters', () => {
    const section = {
      catalog: { selected: [{ id: 'registry-reads', version: '1.0.0' }] },
      parameters: { 'registry-reads': { read_only: true } },
      custom: { documentation: accessRule, another: { ...accessRule, enabled: false } },
    };
    const next = { id: 'docs_ask', rule: { ...accessRule, priority: 10 } };
    const edited = stageCustomEnvironmentRule(JSON.stringify(section), 'access', { id: 'documentation', rule: accessRule }, next);
    expect(JSON.parse(edited)).toEqual({ ...section, custom: { another: section.custom.another, docs_ask: next.rule } });
    expect(JSON.parse(stageCustomEnvironmentRule(edited, 'access', next))).toEqual({ ...section, custom: { another: section.custom.another } });
  });

  it('refuses stale edits, duplicate IDs and invalid type or priority without replacing the draft', () => {
    const value = JSON.stringify({ catalog: { selected: [{ id: 'preset', version: '1.0.0' }] }, custom: { documentation: accessRule } });
    const add = (id: string, rule = accessRule) => stageCustomEnvironmentRule(value, 'access', undefined, { id, rule });
    expect(() => add('preset')).toThrow('already uses this ID');
    expect(() => add('documentation')).toThrow('already uses this ID');
    expect(() => add('Docs')).toThrow('Rule ID');
    expect(() => add('different', { ...accessRule, priority: 9 })).toThrow('Priority');
    expect(() => stageCustomEnvironmentRule(value, 'access', undefined, { id: 'different', rule: detectionRule })).toThrow('access rule');
    expect(() => stageCustomEnvironmentRule(value, 'access', { id: 'documentation', rule: { ...accessRule, enabled: false } })).toThrow('changed');
    expect(() => stageCustomEnvironmentRule('{', 'access', undefined, { id: 'documentation', rule: accessRule })).toThrow('Access rules');
    expect(customEnvironmentRules('{"custom":{"documentation":{"action":"allow"}}}', 'access')).toBeNull();
    expect(customEnvironmentRules(value, 'access')).toEqual([{ id: 'documentation', rule: accessRule }]);
  });
});
