import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { McpCatalogDetailResponse } from '@capsem/sdk';
import Inputs from '../components/shell/EnvironmentMcpCatalogInputs.svelte';

function body(definition: unknown): string {
  const detail = { definition } as McpCatalogDetailResponse;
  return render(Inputs, { props: { detail, selected: false, onstage: vi.fn() } }).body;
}
const remote = (required: boolean) => ({
  kind: 'remote', url: 'https://mcp.example/rpc', secret_binding: { required, description: 'Account token' },
});
const sandbox = (required: boolean) => ({
  kind: 'sandbox', executable: 'worker', args: [], secret_variables: { API_KEY: { required, description: 'Account token' } },
});

describe('MCP servers that need a stored credential', () => {
  it.each([remote(true), sandbox(true)])('cannot be added, because saving refuses the binding', definition => {
    const html = body(definition);
    expect(html).toContain('cannot be added');
    expect(html).toMatch(/<button type="submit" disabled/);
    expect(html).not.toContain('binding ID');
  });

  it.each([remote(false), sandbox(false)])('can be added without an optional credential', definition => {
    const html = body(definition);
    expect(html).toContain('It will run without it.');
    expect(html).not.toMatch(/<button type="submit" disabled/);
    expect(html).not.toContain('binding ID');
  });
});
