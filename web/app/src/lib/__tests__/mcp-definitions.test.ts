import { expect, it, vi } from 'vitest';
import { VmLifecycleState, type SandboxInfo, type VmMcpToolsResponse, type VmSummary } from '@capsem/sdk';
import { reportedMcpDefinition } from '../models/mcp-definitions';

const vms = ['a', 'b', 'other', 'stopped'].map(id => ({
  id, status: id === 'stopped' ? VmLifecycleState.STOPPED : VmLifecycleState.RUNNING,
})) as VmSummary[];
const readers = (digests: Record<string, string>) => ({
  vm: vi.fn(async (id: string) => ({
    environment: { boot: { environment_id: id === 'other' ? 'another' : 'environment', revision_id: 'r' } },
  }) as unknown as SandboxInfo),
  tools: vi.fn(async (id: string) => ({
    tools: digests[id] ? [{ original_name: 'read', definition_digest: digests[id] }] : [],
  }) as unknown as VmMcpToolsResponse),
});

it('reads a tool definition only from running sandboxes of the environment', async () => {
  const read = readers({ a: 'one', b: 'one', other: 'two', stopped: 'three' });
  expect((await reportedMcpDefinition('environment', 'review', 'read', vms, read))?.definition_digest).toBe('one');
  expect(read.tools.mock.calls.map(([id]) => id)).toEqual(['a', 'b']);
  expect(await reportedMcpDefinition('environment', 'review', 'read', vms, readers({}))).toBeNull();
});

it('refuses to choose between different definitions', async () => {
  await expect(reportedMcpDefinition('environment', 'review', 'read', vms, readers({ a: 'one', b: 'two' })))
    .rejects.toThrow('different definitions');
});
