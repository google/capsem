import {AgentOperation, delegatedBearer, type AgentAccessScope, type AgentAccessSummary} from '@capsem/sdk';
import {listAgentAccess} from '@capsem/sdk/operations';
import {Transport} from '@capsem/sdk/transport';
import type {Config} from './config.js';

/** Which groups of tools a grant can use. A tool outside its group could only be refused. */
export interface Offers {
  discover: boolean;
  environments: boolean;
  inspectVms: boolean;
  propose: boolean;
  /** A new environment also names the VM generation it starts from. */
  proposeNew: boolean;
  cancel: boolean;
  execute: boolean;
  launch: boolean;
  run: boolean;
  manage: boolean;
}

export function offers(scope: AgentAccessScope): Offers {
  const may = (operation: AgentOperation): boolean => scope.operations.includes(operation);
  const namesEnvironment = scope.environment_ids.length > 0;
  // Launching reads the environment's current revision first.
  const launch = may(AgentOperation.LAUNCH) && may(AgentOperation.INSPECT) && namesEnvironment;
  const bound = scope.sessions.length > 0;
  const reachesVm = launch || bound;
  const manage = launch && may(AgentOperation.MANAGE_OWNED_SESSIONS);
  const propose = may(AgentOperation.PROPOSE) && reachesVm;
  return {
    discover: may(AgentOperation.DISCOVER),
    environments: may(AgentOperation.INSPECT) && namesEnvironment,
    inspectVms: may(AgentOperation.INSPECT) && reachesVm,
    propose,
    proposeNew: propose && (manage || bound),
    cancel: propose && may(AgentOperation.CANCEL_OWN),
    execute: may(AgentOperation.EXECUTE) && reachesVm,
    launch,
    run: launch && may(AgentOperation.EXECUTE),
    manage,
  };
}

/** A delegated caller is shown only its own grant. */
export async function readAccess(config: Config, signal?: AbortSignal): Promise<AgentAccessSummary> {
  const token = delegatedBearer(config.accessId, config.capability);
  const transport = new Transport(config.gatewayUrl, token, {timeoutMs: config.timeoutMs});
  const {access} = await listAgentAccess(transport, signal === undefined ? {} : {signal});
  const [own] = access;
  if (own === undefined || access.length !== 1 || own.id !== config.accessId) throw new Error('Delegated access identity changed');
  return own;
}
