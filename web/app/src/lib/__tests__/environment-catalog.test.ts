import { CatalogEntryStatus, DetectionLevel, EnvironmentCapabilityDecision as Decision, type McpCatalogDetailResponse, type RuleCatalogDetailResponse } from '@capsem/sdk';
import { describe, expect, it, vi } from 'vitest';
import { reviewedDraft, editableFields, environmentChanges } from '../models/environment-editor';
import { catalogDraftSelections, currentCatalogSelection, mcpPermissionServerIds, removeCatalogSelection, stageInlineMcpServer, stageMcpCatalogSelection, stageMcpPermission, stageRuleCatalogSelection, stageSkillCatalogSelection } from '../models/environment-catalog';
import { prepareMcpCatalogReview } from '../models/environment-mcp-review';

const selection = {
  id: 'review', version: '2.0.0', catalog_reference: 'registry.example/team/skills:stable',
  resolved_digest: `sha256:${'a'.repeat(64)}`,
};
const expected = {
  id: 'review', version: '2.0.0', expected_catalog: {
    reference: selection.catalog_reference, digest: selection.resolved_digest,
  },
};

describe('typed rule preset configuration', () => {
  const detail: RuleCatalogDetailResponse = {
    selection,
    metadata: { id: 'review', version: '2.0.0', name: 'Review', license: 'Apache-2.0', publisher: 'Capsem',
      provenance: 'https://example.com/rules', status: CatalogEntryStatus.ACTIVE, compatibility: { min_runtime_contract: 1 } },
    definition: { kind: 'access', rule: { name: 'Review', action: Decision.BLOCK, match: 'http.host == {{host}}' } },
    parameters: {
      host: { type: 'text', default: 'api', max_bytes: 4 },
      port: { type: 'integer', default: 443, min: 1, max: 65535 },
      prompt: { type: 'boolean', default: true },
      mode: { type: 'choice', default: 'normal', choices: ['normal', 'strict'] },
    },
  };

  it('stages scalar overrides with the inspected digest and preserves the exact draft review', () => {
    const fields = editableFields();
    fields.name = 'policy';
    const original = reviewedDraft(fields);
    const overrides = { host: 'éé', port: 8443, prompt: false, mode: 'strict' };
    fields.sections.access = stageRuleCatalogSelection('{}', detail, overrides);
    const after = reviewedDraft(fields);
    expect(after.access).toEqual({ catalog: { selected: [expected] }, parameters: { review: overrides } });
    expect(environmentChanges(original, after)).toMatchObject([{ label: 'Access rules' }]);
  });

  it('resets just the current preset overrides and keeps its saved pin', () => {
    const initial = JSON.stringify({ catalog: { selected: [{ id: 'review', version: '2.0.0' }, { id: 'other', version: '1' }] },
      parameters: { review: { host: 'old' }, other: { mode: 'strict' } } });
    const staged = JSON.parse(stageRuleCatalogSelection(initial, detail, {}, selection));
    expect(staged.catalog).toEqual(JSON.parse(initial).catalog);
    expect(staged.parameters).toEqual({ other: { mode: 'strict' } });
    const moved = { ...detail, selection: { ...selection, resolved_digest: `sha256:${'b'.repeat(64)}` } };
    expect(() => stageRuleCatalogSelection(initial, moved, { host: 'next' }, selection)).toThrow('differs from the saved digest');
  });

  it('refuses unsupported values and unknown names before staging', () => {
    const invalid = [{ host: 'ééé' }, { host: '' }, { port: 70000 }, { port: 1.1 }, { prompt: 'false' },
      { mode: 'other' }, { undeclared: true }];
    for (const values of invalid) expect(() => stageRuleCatalogSelection('{}', detail, values)).toThrow('Rule parameter');
  });

  it('uses the replacement detection version defaults and preserves other rules and parameters', () => {
    const input = JSON.stringify({
      custom: { stop: { name: 'Stop', level: 'high', match: 'http.host == "invalid.example"' } },
      parameters: { review: { host: 'old.example' }, other: { host: 'keep.example' } },
      catalog: { selected: [{ id: 'review', version: '1' }, { id: 'other', version: '3' }] },
    });
    const detection: RuleCatalogDetailResponse = { ...detail, definition: {
      kind: 'detection', rule: { name: 'Witness', level: DetectionLevel.HIGH, match: 'http.host == {{host}}' },
    } };
    const result = JSON.parse(stageRuleCatalogSelection(input, detection, {}));
    expect(result.catalog.selected).toEqual([expected, { id: 'other', version: '3' }]);
    expect(result.parameters).toEqual({ other: { host: 'keep.example' } });
    expect(result.custom).toEqual(JSON.parse(input).custom);
  });
});

describe('inline MCP servers in an editable draft', () => {
  const remote = { kind: 'remote' as const, url: 'https://tools.example/mcp', headers: { 'x-team': 'documentation' } };
  const sandbox = { kind: 'sandbox' as const, executable: '/usr/bin/review', args: ['', 'a b', 'two\nlines'], workdir: '/work' };
  const mcps = {
    catalog: { selected: [{ id: 'review', version: '2.0.0' }] },
    servers: { search: remote },
    permissions: { search: { enabled: false }, review: { default: Decision.ASK } },
  };
  const value = JSON.stringify(mcps);

  it('puts the exact URL and argument vector into the existing environment review', () => {
    const fields = editableFields();
    fields.name = 'review workspace';
    fields.image = 'registry.example/team/workspace:1.0.0';
    fields.sections.mcps = value;
    const before = reviewedDraft(fields);
    fields.sections.mcps = stageInlineMcpServer(value, 'helper', { launch: sandbox, hasImage: true });
    const after = reviewedDraft(fields);
    expect(after.mcps).toEqual({ ...mcps, servers: { search: remote, helper: sandbox } });
    expect(environmentChanges(before, after)).toMatchObject([{ label: 'MCP servers and permissions' }]);
    expect(environmentChanges(before, after)[0]?.after).toContain('two\\nlines');
  });

  it('edits the launch fields while keeping advanced configuration and removes only the selected server and policy', () => {
    const url = 'https://next.example/mcp';
    const staged = stageInlineMcpServer(value, 'search', { previous: remote, launch: { kind: 'remote', url }, hasImage: false });
    const updated = { ...remote, url };
    expect(JSON.parse(staged)).toEqual({ ...mcps, servers: { search: updated } });
    expect(JSON.parse(stageInlineMcpServer(staged, 'search', { previous: updated }))).toEqual({
      catalog: mcps.catalog, servers: {}, permissions: { review: mcps.permissions.review },
    });
    expect(() => stageInlineMcpServer(staged, 'search', { previous: remote })).toThrow('changed while editing');
  });

  it('rejects collisions, reserved IDs, invalid endpoints, and sandbox launches without an image', () => {
    for (const id of ['local', 'builtin', 'test__name', 'review', 'search']) {
      expect(() => stageInlineMcpServer(value, id, { launch: remote, hasImage: false })).toThrow(/ID|already/);
    }
    expect(() => stageInlineMcpServer(value, 'new', { launch: { ...remote, url: 'ftp://tools.example/mcp' }, hasImage: false }))
      .toThrow('HTTP or HTTPS endpoint');
    expect(() => stageInlineMcpServer(value, 'new', { launch: sandbox, hasImage: false })).toThrow('Choose an image');
    expect(() => stageInlineMcpServer('{', 'new', { launch: remote, hasImage: false })).toThrow('Check the configuration');
  });
});

describe('MCP permissions in an editable draft', () => {
  const mcps = {
    catalog: { selected: [{ id: 'review', version: '2.0.0' }] },
    servers: { search: { kind: 'remote' as const, url: 'https://search.example/mcp' } },
    permissions: { review: { default: Decision.ASK }, search: { enabled: false } },
  };
  const value = JSON.stringify(mcps);

  it('admits the built-in, inline, and selected catalog server identities only', () => {
    expect(mcpPermissionServerIds(mcps)).toEqual(['local', 'review', 'search']);
    expect(() => stageMcpPermission(value, 'removed', { default: Decision.BLOCK })).toThrow('Choose a configured MCP server');
  });

  it('stages a server default and tool override without changing launch definitions or other permissions', () => {
    const fields = editableFields();
    fields.name = 'review workspace';
    const changed = stageMcpPermission(value, 'review', { enabled: false, default: Decision.BLOCK });
    fields.sections.mcps = stageMcpPermission(changed, 'review', { tool: 'read', decision: Decision.ALLOW });
    const staged = reviewedDraft(fields).mcps;
    expect(staged).toEqual({ ...mcps, permissions: {
      ...mcps.permissions, review: { enabled: false, default: Decision.BLOCK, tools: { read: Decision.ALLOW } },
    } });
  });

  it('records an approved definition only while the tool stays allowed', () => {
    const digest = 'a'.repeat(64);
    const pinned = stageMcpPermission(value, 'review', { tool: 'read', decision: Decision.ALLOW, definition: digest });
    expect(JSON.parse(pinned).permissions.review.tool_pins).toEqual({ read: digest });
    const kept = stageMcpPermission(pinned, 'review', { tool: 'write', decision: Decision.ASK });
    expect(JSON.parse(kept).permissions.review.tool_pins).toEqual({ read: digest });
    for (const decision of [Decision.ASK, Decision.BLOCK, 'inherit'] as const) {
      const changed = stageMcpPermission(kept, 'review', { tool: 'read', decision });
      expect(JSON.parse(changed).permissions.review).not.toHaveProperty('tool_pins');
    }
  });

  it('inherits the server default by removing only the named override', () => {
    const changed = stageMcpPermission(value, 'review', { tool: 'read', decision: Decision.BLOCK });
    const retained = stageMcpPermission(changed, 'review', { tool: 'write', decision: Decision.ASK });
    const inherited = stageMcpPermission(retained, 'review', { tool: 'read', decision: 'inherit' });
    expect(JSON.parse(inherited).permissions.review).toEqual({ default: Decision.ASK, tools: { write: Decision.ASK } });
    expect(() => stageMcpPermission('{', 'review', { default: Decision.ASK })).toThrow('Check the configuration');
  });
});

describe('catalog selections in an editable draft', () => {
  it('removes a selected skill from the draft without requiring a published catalog', () => {
    const sibling = { id: 'other', version: '1.0.0', expected_catalog: expected.expected_catalog };
    const draft = JSON.stringify({ selected: [expected, sibling] });
    expect(catalogDraftSelections(draft, 'skills')).toEqual([expected, sibling]);
    const changed = removeCatalogSelection(draft, 'skills', 'review');
    expect(catalogDraftSelections(changed, 'skills')).toEqual([sibling]);
    expect(removeCatalogSelection(draft, 'skills', 'unknown')).toBe(draft);
  });

  it('removes only the selected rule and its own overrides in the chosen family', () => {
    const fields = editableFields();
    fields.name = 'policy';
    fields.sections.access = JSON.stringify({
      catalog: { selected: [expected, { id: 'sibling', version: '1.0.0' }] },
      parameters: { review: { host: 'old.example' }, sibling: { host: 'still.example' } },
      custom: { extra: { name: 'Extra', action: 'block', match: 'http.host == "extra.example"' } },
    });
    fields.sections.detection = JSON.stringify({ catalog: { selected: [expected] }, parameters: { review: { host: 'observe.example' } } });
    const before = reviewedDraft(fields);
    fields.sections.access = removeCatalogSelection(fields.sections.access, 'access', 'review');
    const after = reviewedDraft(fields);
    expect(after.access).toEqual({ ...before.access, catalog: { selected: [{ id: 'sibling', version: '1.0.0' }] },
      parameters: { sibling: { host: 'still.example' } } });
    expect(after.detection).toEqual(before.detection);
    expect(environmentChanges(before, after)).toMatchObject([{ label: 'Access rules' }]);
    expect(() => removeCatalogSelection('{', 'access', 'review')).toThrow('Check the configuration for Access rules');
  });

  it('changes only the selected skill and puts the inspected snapshot in review', () => {
    const fields = editableFields();
    fields.name = 'test-environment';
    fields.sections.skills = JSON.stringify({ selected: [{ id: 'other', version: '1' }] });
    const before = reviewedDraft(fields);
    fields.sections.skills = stageSkillCatalogSelection(fields.sections.skills, selection);
    const after = reviewedDraft(fields);
    expect(after.skills?.selected).toEqual([{ id: 'other', version: '1' }, expected]);
    expect(environmentChanges(before, after)).toMatchObject([{ label: 'Skills' }]);
    expect(environmentChanges(before, after)[0]?.after).toContain(selection.resolved_digest);
  });

  it('preserves an unchanged saved selector even if the published digest moved', () => {
    const baseline = JSON.stringify({ selected: [{ id: 'review', version: '2.0.0' }] });
    expect(stageSkillCatalogSelection(baseline, selection)).toBe(baseline);
    expect(currentCatalogSelection(baseline, 'skills', selection.id)?.expected_catalog).toBeUndefined();
    const staged = stageSkillCatalogSelection('{}', selection);
    expect(stageSkillCatalogSelection(staged, { ...selection, resolved_digest: `sha256:${'b'.repeat(64)}` }))
      .toContain('b'.repeat(64));
  });

  it('leaves invalid section text for the operator to repair', () => {
    expect(() => stageSkillCatalogSelection('{"selected":42}', selection)).toThrow('Check the configuration for Skills');
    expect(currentCatalogSelection('{', 'skills', selection.id)).toBeUndefined();
  });

  it('stages only MCP inputs and removes configuration and permissions with a selected server', () => {
    const binding = '00000000-0000-4000-8000-000000000011';
    const section = JSON.stringify({
      catalog: { selected: [{ id: 'other', version: '1' }] },
      catalog_configuration: { other: { values: { ROOM: 'keep' } } },
      permissions: { review: { default: 'block' }, other: { default: 'ask' } },
    });
    const staged = stageMcpCatalogSelection(section, selection, { values: { 'X-Workspace': 'example' }, binding_id: binding });
    expect(JSON.parse(staged)).toMatchObject({
      catalog: { selected: [{ id: 'other', version: '1' }, expected] },
      catalog_configuration: { other: { values: { ROOM: 'keep' } }, review: { values: { 'X-Workspace': 'example' }, binding_id: binding } },
    });
    const removed = JSON.parse(removeCatalogSelection(staged, 'mcps', 'review'));
    expect(removed.catalog.selected).toEqual([{ id: 'other', version: '1' }]);
    expect(Object.keys(removed.catalog_configuration)).toEqual(['other']);
    expect(Object.keys(removed.permissions)).toEqual(['other']);
  });

  it('refuses to configure a saved version against a different digest', () => {
    const section = JSON.stringify({ catalog: { selected: [{ id: selection.id, version: selection.version }] } });
    const saved = { ...selection, resolved_digest: `sha256:${'b'.repeat(64)}` };
    expect(() => stageMcpCatalogSelection(section, selection, {}, saved)).toThrow('saved digest');
    const staged = JSON.parse(stageMcpCatalogSelection(section, selection, { values: { ROOM: 'update' } }, selection));
    expect(staged.catalog.selected).toEqual([{ id: selection.id, version: selection.version }]);
  });
});

describe('MCP launch review', () => {
  const detail = {
    selection,
    definition: { kind: 'sandbox', executable: '/opt/bin/review', args: ['--stdio', 'exact\ninput'], workdir: '/workspace' },
  } satisfies Pick<McpCatalogDetailResponse, 'selection' | 'definition'>;
  const draft = {
    name: 'workspace', mcps: { catalog: { selected: [{ id: selection.id, version: selection.version }] } },
  };

  it('pins a manually supplied selector to the definition shown in review', async () => {
    const read = vi.fn().mockResolvedValue(detail);
    const result = await prepareMcpCatalogReview(draft, undefined, read);
    expect(read).toHaveBeenCalledWith(selection.id, selection.version);
    expect(result.draft.mcps?.catalog?.selected).toEqual([expected]);
    expect(result.launches).toEqual([{ pin: selection, definition: detail.definition }]);
    expect(draft.mcps.catalog.selected).toEqual([{ id: selection.id, version: selection.version }]);
  });

  it('rejects a changed catalog after inspection and keeps a saved exact definition offline', async () => {
    const changed = { ...detail, selection: { ...selection, resolved_digest: `sha256:${'b'.repeat(64)}` } };
    const read = vi.fn().mockResolvedValue(changed);
    await expect(prepareMcpCatalogReview(
      { name: 'workspace', mcps: { catalog: { selected: [expected] } } }, undefined, read,
    )).rejects.toThrow('MCP catalog selection changed');
    read.mockClear();
    const saved = { name: 'workspace', mcps: { catalog: { selected: [selection] }, catalog_configuration: { review: detail.definition } } };
    const result = await prepareMcpCatalogReview(draft, saved, read);
    expect(read).not.toHaveBeenCalled();
    expect(result.draft).toEqual(draft);
    expect(result.launches[0]?.definition).toEqual(detail.definition);
  });
});
