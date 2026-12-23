import {TimelineLayer, type EnvironmentRevisionReference, type Hypervisor} from '@capsem/sdk';
import {z} from 'zod';
import type {Offers} from './access.js';
import {defined, environmentId, timeoutSecs, vmId, type RegisterTool} from './tools.js';

const count = z.number().int().positive();
const limit = count.optional().describe('Most entries to return');
const vm = {vm_id: vmId};

/** Delegated launches must use the environment's current revision. */
async function current(hypervisor: Hypervisor, id: string, signal: AbortSignal): Promise<EnvironmentRevisionReference> {
  const {document} = await hypervisor.environments.info(id, {signal});
  return {environment_id: id, revision_id: document.identity.revision_id};
}

/** VMs launched under this grant, and commands in any VM it reaches. */
export function registerVmTools(registerTool: RegisterTool, hypervisor: Hypervisor, offered: Offers): void {
  if (offered.launch) {
    registerTool('capsem_vm_create', {
      description: 'Launch a VM from the current revision of an allowed environment and return its ID. '
        + 'The environment decides its image, variables, tools and network policy.',
      effect: 'add',
      input: {
        environment_id: environmentId,
        name: z.string().min(1).optional().describe('Name for a VM that is kept when it stops; omit for a temporary one'),
      },
    }, async ({environment_id, name}, {signal}) => {
      const environment = await current(hypervisor, environment_id, signal);
      const created = await hypervisor.create({environment, ...defined({name}), signal});
      return {vm_id: created.id, name: created.name};
    });
  }
  if (offered.run) {
    registerTool('capsem_vm_run', {
      description: 'Run one command in a fresh VM from an allowed environment, delete the VM, and return stdout, stderr and exit code.',
      effect: 'execute',
      input: {
        environment_id: environmentId, command: z.string().min(1).describe('Shell command to run'), timeout_secs: timeoutSecs,
      },
    }, async ({environment_id, command, timeout_secs}, {signal}) => {
      const environment = await current(hypervisor, environment_id, signal);
      return hypervisor.run(command, {environment, ...defined({timeout_secs}), signal});
    });
  }
  if (offered.execute) {
    registerTool('capsem_vm_exec', {
      description: 'Run a shell command in a running VM and return stdout, stderr and exit code.',
      effect: 'execute',
      input: {...vm, command: z.string().min(1).describe('Shell command to run'), timeout_secs: timeoutSecs},
    }, ({vm_id, command, timeout_secs}, {signal}) =>
      hypervisor.vm({id: vm_id}).exec(command, {...defined({timeout_secs}), signal}));
  }
  if (offered.manage) {
    registerOwnedVmTools(registerTool, hypervisor);
    registerRecordTools(registerTool, hypervisor);
  }
}

function registerOwnedVmTools(registerTool: RegisterTool, hypervisor: Hypervisor): void {
  registerTool('capsem_vm_list', {
    description: 'List the VMs launched with this access, with lifecycle, resources and telemetry.', effect: 'read', input: {},
  }, (_input, options) => hypervisor.list(options));
  registerTool('capsem_vm_info', {
    description: 'Read lifecycle, environment, resource, network and telemetry details for a VM.', effect: 'read', input: vm,
  }, ({vm_id}, options) => hypervisor.vm({id: vm_id}).info(options));
  registerTool('capsem_vm_start', {
    description: 'Start a stopped VM.', effect: 'set', input: vm,
  }, ({vm_id}, options) => hypervisor.vm({id: vm_id}).start(options));
  registerTool('capsem_vm_stop', {
    description: 'Stop a VM. A temporary VM is deleted when it stops.', effect: 'destroy', input: vm,
  }, ({vm_id}, options) => hypervisor.vm({id: vm_id}).stop(options));
  registerTool('capsem_vm_delete', {
    description: 'Delete a VM and everything stored in it.', effect: 'destroy', input: vm,
  }, ({vm_id}, options) => hypervisor.vm({id: vm_id}).delete(options));
  registerTool('capsem_vm_persist', {
    description: 'Keep a temporary VM under a name.', effect: 'set',
    input: {...vm, name: z.string().min(1).describe('Name to keep the VM under')},
  }, ({vm_id, name}, options) => hypervisor.vm({id: vm_id}).persist(name, options));
  registerTool('capsem_container_status', {
    description: 'Read whether the VM\'s container is pulling, starting, running, exited or failed.', effect: 'read', input: vm,
  }, ({vm_id}, options) => hypervisor.vm({id: vm_id}).container.status(options));
}

/** What happened in a VM. */
function registerRecordTools(registerTool: RegisterTool, hypervisor: Hypervisor): void {
  registerTool('capsem_vm_logs', {
    description: 'Read the serial and process logs of a VM.', effect: 'read',
    input: {
      ...vm,
      grep: z.string().optional().describe('Only lines containing this text'),
      tail: count.optional().describe('Only the last lines'),
      max_bytes: count.optional().describe('Most log bytes to return'),
    },
  }, ({vm_id, ...options}, {signal}) => hypervisor.vm({id: vm_id}).log({...defined(options), signal}));
  registerTool('capsem_vm_timeline', {
    description: 'Read the correlated command, tool, network, file and model timeline of a VM.', effect: 'read',
    input: {
      ...vm, limit,
      trace_id: z.string().optional().describe('Only events of this trace'),
      since: z.string().optional().describe('Only events newer than this age, such as 5m or 1h'),
      layers: z.array(z.enum(TimelineLayer)).optional().describe('Only these kinds of event'),
    },
  }, ({vm_id, ...options}, {signal}) => hypervisor.vm({id: vm_id}).timeline({...defined(options), signal}));
  registerTool('capsem_vm_history', {
    description: 'Read the commands run in a VM, a page at a time.', effect: 'read',
    input: {
      ...vm, limit,
      offset: z.number().int().nonnegative().optional().describe('Entries to skip'),
      search: z.string().optional().describe('Only commands containing this text'),
    },
  }, ({vm_id, ...options}, {signal}) => hypervisor.vm({id: vm_id}).history({...defined(options), signal}));
  registerTool('capsem_vm_stats', {
    description: 'Read request, token, cost and tool-call totals for a VM.', effect: 'read', input: vm,
  }, ({vm_id}, options) => hypervisor.vm({id: vm_id}).stats.summary(options));
  registerTool('capsem_vm_stats_detail', {
    description: 'Read the security, network, file, process, tool and model events of a VM.', effect: 'read', input: vm,
  }, ({vm_id}, options) => hypervisor.vm({id: vm_id}).stats.details(options));
}
