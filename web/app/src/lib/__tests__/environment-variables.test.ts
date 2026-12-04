import { describe, expect, it } from 'vitest';
import { editableFields, environmentChanges, reviewedDraft } from '../models/environment-editor';
import { stageEnvironmentVariable } from '../models/environment-variables';

const binding = JSON.stringify({
  example: { binding_id: '00000000-0000-4000-8000-000000000001', env_name: 'BOUND_VALUE' },
});

describe('ordinary variables in the environment draft', () => {
  it('reviews exact empty and multiline values without changing bindings', () => {
    const fields = editableFields();
    fields.name = 'variable-editor';
    fields.sections.variables = '{"EMPTY":"","LABEL":"old"}';
    fields.sections.secrets = binding;
    const before = reviewedDraft(fields);
    fields.sections.variables = stageEnvironmentVariable(fields.sections.variables, {
      previous: { name: 'LABEL', value: 'old' }, next: { name: 'TEXT', value: 'two words\nβ=3\t ' }, bindings: binding,
    });
    const after = reviewedDraft(fields);
    expect(after.variables).toEqual({ EMPTY: '', TEXT: 'two words\nβ=3\t ' });
    expect(after.secrets).toEqual(before.secrets);
    expect(environmentChanges(before, after)).toMatchObject([{ label: 'Environment variables' }]);
  });

  it('removes only the selected variable and refuses a stale editor', () => {
    const draft = '{"DROP":"old","KEEP":""}';
    expect(JSON.parse(stageEnvironmentVariable(draft, { previous: { name: 'DROP', value: 'old' } }))).toEqual({ KEEP: '' });
    expect(() => stageEnvironmentVariable(draft, { previous: { name: 'DROP', value: '' } })).toThrow('changed while editing');
    expect(() => stageEnvironmentVariable('[]', { previous: { name: 'DROP', value: '' } })).toThrow('Check the environment variables');
  });

  it('reports overlapping names and validates exact UTF-8 bytes and counts', () => {
    const add = (name: string, value: string, draft = '{"KEEP":""}') => stageEnvironmentVariable(draft, { next: { name, value }, bindings: binding });
    expect(() => add('KEEP', 'different')).toThrow('already exists');
    expect(() => add('BOUND_VALUE', '')).toThrow('uses this variable name');
    expect(() => add('invalid-name', '')).toThrow('valid variable name');
    expect(() => add('NORMAL', '\0')).toThrow('NUL');
    expect(JSON.parse(add('NORMAL', 'é'.repeat(8192))).NORMAL).toHaveLength(8192);
    expect(() => add('NORMAL', 'é'.repeat(8193))).toThrow('16384');
    const entries = Array.from({ length: 127 }, (_, index) => [`VAR_${index}`, '']);
    expect(() => add('EXTRA', '', JSON.stringify(Object.fromEntries(entries)))).toThrow('128');
    const large = Array.from({ length: 15 }, (_, index) => [`VAR_${index}`, 'a'.repeat(16384)]);
    expect(() => add('EXTRA', 'b'.repeat(16384), JSON.stringify(Object.fromEntries(large)))).toThrow('262144');
  });
});
