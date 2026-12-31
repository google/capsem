import { EnvironmentRuleSource, SecurityRuleAction } from '@capsem/sdk';
import { render } from 'svelte/server';
import { expect, it } from 'vitest';
import View from '../components/shell/EnvironmentRuleView.svelte';

const rule = {
  id: 'environment.access.keep-udp', name: 'Keep UDP', condition: 'udp.port == "53"', action: SecurityRuleAction.BLOCK,
  priority: 10, enabled: true, source: EnvironmentRuleSource.ENVIRONMENT, locked: false, detection_level: null,
  editable_key: null,
};

it('says why a rule is not enforced, and nothing for one that is', () => {
  const html = (unenforced_reason: string | null) =>
    render(View, { props: { rules: [{ ...rule, unenforced_reason }], value: '' } }).body;
  expect(html('no rule is asked about UDP traffic')).toContain('Not enforced: no rule is asked about UDP traffic.');
  expect(html(null)).not.toContain('Not enforced');
});
