import { VmLifecycleState, type SandboxInfo, type VmMcpTool, type VmMcpToolsResponse, type VmSummary } from '@capsem/sdk';

export interface McpDefinitionReaders {
  vm(id: string): Promise<SandboxInfo>;
  tools(id: string, server: string): Promise<VmMcpToolsResponse>;
}

/** The definition running sandboxes of one environment report for a tool now. */
export async function reportedMcpDefinition(
  environmentId: string, server: string, tool: string, vms: VmSummary[], read: McpDefinitionReaders,
): Promise<VmMcpTool | null> {
  const found = new Map<string, VmMcpTool>();
  for (const vm of vms.filter(candidate => candidate.status === VmLifecycleState.RUNNING)) {
    const environment = (await read.vm(vm.id)).environment;
    if (environment?.boot?.environment_id !== environmentId) continue;
    const reported = (await read.tools(vm.id, server)).tools.find(item => item.original_name === tool);
    if (reported) found.set(reported.definition_digest, reported);
  }
  if (found.size > 1) throw new Error('Running sandboxes report different definitions for this tool.');
  return found.values().next().value ?? null;
}
