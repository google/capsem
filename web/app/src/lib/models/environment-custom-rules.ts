import { EnvironmentDraftSchema } from '@capsem/sdk';
import type { EnvironmentAccessRule, EnvironmentDetectionRule } from '@capsem/sdk';
import { environmentSections, sameEnvironmentValue } from './environment-editor';

export type CustomRuleSection = 'access' | 'detection';
export type CustomEnvironmentRule = { id: string; rule: EnvironmentAccessRule | EnvironmentDetectionRule };

function readRules(value: string, kind: CustomRuleSection) {
  try {
    const rules: unknown = JSON.parse(value);
    const parsed = EnvironmentDraftSchema.safeParse({ name: 'rule editor', [kind]: rules });
    if (parsed.success && sameEnvironmentValue(parsed.data[kind], rules)) return parsed.data[kind];
  } catch {
    // Leave the original draft available for correction in the JSON editor.
  }
  return null;
}

export function customEnvironmentRules(value: string, kind: CustomRuleSection): CustomEnvironmentRule[] | null {
  const rules = readRules(value, kind);
  return rules ? Object.entries(rules.custom ?? {}).map(([id, rule]) => ({ id, rule })) : null;
}

export function stageCustomEnvironmentRule(
  value: string, kind: CustomRuleSection, previous: CustomEnvironmentRule | undefined, next?: CustomEnvironmentRule,
): string {
  const rules = readRules(value, kind);
  if (!rules) throw new Error(`Check the configuration for ${environmentSections[kind]}.`);
  const custom: Record<string, CustomEnvironmentRule['rule']> = { ...rules.custom };
  if (previous) {
    if (!Object.hasOwn(custom, previous.id) || !sameEnvironmentValue(previous.rule, custom[previous.id])) {
      throw new Error('This rule changed while editing. Reopen it to use the current draft.');
    }
    delete custom[previous.id];
  }
  if (!next) return JSON.stringify({ ...rules, custom }, null, 2);

  if (!/^[a-z0-9_-]{1,64}$/.test(next.id)) throw new Error('Rule ID must use 1–64 lowercase letters, digits, underscores, or hyphens.');
  if (Object.hasOwn(custom, next.id) || rules.catalog?.selected?.some(item => item.id === next.id)) {
    throw new Error('A rule or selected preset already uses this ID.');
  }
  const rule = next.rule;
  if (!rule.name.trim() || !rule.match.trim()) throw new Error('Enter a rule name and a match expression.');
  if ('priority' in rule && rule.priority != null && (!Number.isInteger(rule.priority) || rule.priority < 10 || rule.priority > 1000)) {
    throw new Error('Priority must be an integer from 10 to 1000.');
  }
  const result = JSON.stringify({ ...rules, custom: { ...custom, [next.id]: rule } }, null, 2);
  if (!readRules(result, kind)) throw new Error(`Check your ${kind} rule.`);
  return result;
}
