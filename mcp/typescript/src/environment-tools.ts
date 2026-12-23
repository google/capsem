import {CredentialHttpBindingSchema, EnvironmentDraftSchema, type AgentAccessScope, type Hypervisor} from '@capsem/sdk';
import {z} from 'zod';
import type {Offers} from './access.js';
import {defined, environmentId, vmId, type RegisterTool} from './tools.js';

const proposal = {
  request_id: z.uuidv4().describe('New UUIDv4 for this proposal; repeat it only when retrying the same one'),
  specification: EnvironmentDraftSchema.describe('Complete proposed environment, not a patch'),
  reason: z.string().min(1).describe('Why the change is needed; the operator reads this'),
};

/** Saved environments, and requests an operator must approve. */
export function registerEnvironmentTools(
  registerTool: RegisterTool, hypervisor: Hypervisor, offered: Offers, scope: AgentAccessScope,
): void {
  if (offered.environments) {
    registerTool('capsem_environment_list', {
      description: 'List the saved environments this access can read. Follow next_cursor for more.', effect: 'read',
      input: {
        search: z.string().min(1).optional().describe('Text to find in environment names'),
        after: z.string().min(1).optional().describe('next_cursor from the previous page'),
        limit: z.number().int().min(1).max(64).optional().describe('Most environments to return'),
      },
    }, (query, {signal}) => hypervisor.environments.list({...defined(query), signal}));
    registerTool('capsem_environment_get', {
      description: 'Read a saved environment and its current revision.', effect: 'read', input: {environment_id: environmentId},
    }, ({environment_id}, options) => hypervisor.environments.info(environment_id, options));
  }
  if (offered.inspectVms) {
    registerTool('capsem_credential_list', {
      description: 'List the credential bindings already approved for a running VM. Secret values are never returned.',
      effect: 'read', input: {vm_id: vmId},
    }, ({vm_id}, options) => hypervisor.credentials.listForVm(vm_id, options));
  }
  if (offered.propose) {
    registerTool('capsem_environment_update', {
      description: 'Propose a change to the environment of your running VM, for operator review. '
        + 'Exactly one VM you reach must be running that environment.',
      effect: 'set',
      input: {
        ...proposal, environment_id: environmentId,
        base_revision_id: z.uuid().describe('Revision the change was written against, from capsem_environment_get'),
      },
    }, ({environment_id, ...request}, options) => hypervisor.environments.change(environment_id, request, options));
    registerTool('capsem_credential_request', {
      description: 'Ask the operator to let a running VM use a credential. Repeat the same call to check the review; '
        + 'approval returns an opaque reference, never the secret.',
      effect: 'set',
      input: {
        vm_id: vmId,
        binding_id: z.uuid().optional().describe('Registered binding ID; give this or binding'),
        binding: CredentialHttpBindingSchema.optional().describe('Exact HTTPS origin and request placement; give this or binding_id'),
      },
    }, ({vm_id, binding_id, binding}, options) => {
      const selected = binding_id ?? binding;
      if (selected === undefined || (binding_id !== undefined && binding !== undefined)) {
        throw new TypeError('Select either a credential binding ID or an exact HTTPS binding.');
      }
      return hypervisor.credentials.requestAccess(vm_id, selected, options);
    });
  }
  if (offered.proposeNew) {
    registerTool('capsem_environment_create', {
      description: 'Propose a new environment based on the one your running VM uses. Operator approval creates it.',
      effect: 'set', input: {...proposal, vm_id: vmId},
    }, async ({vm_id, ...request}, options) => {
      const generation = scope.sessions.find(session => session.session_id === vm_id)?.owner_generation
        ?? (await hypervisor.vm({id: vm_id}).info(options)).environment?.owner_generation;
      if (generation == null) throw new TypeError('This VM was not launched from a saved environment.');
      return hypervisor.environments.create({...request, requesting_sandbox: {session_id: vm_id, generation}}, options);
    });
  }
}
