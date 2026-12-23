import {RequestDecision, type Hypervisor} from '@capsem/sdk';
import {getRequestStatus} from '@capsem/sdk/operations';
import type {Transport} from '@capsem/sdk/transport';
import {z} from 'zod';
import type {Offers} from './access.js';
import type {RegisterTool} from './tools.js';

const requestId = z.uuidv4().describe('request_id of a proposal made with this access');

/** The outcome of this caller's own proposals. Approval belongs to the operator. */
export function registerRequestTools(
  registerTool: RegisterTool, hypervisor: Hypervisor, transport: Transport, offered: Offers,
): void {
  if (offered.propose) {
    registerTool('capsem_request_get', {
      description: 'Read whether your proposal is pending, approved, denied or applied.', effect: 'read', input: {request_id: requestId},
    }, ({request_id}, options) => getRequestStatus(transport, {id: request_id}, options));
  }
  if (offered.cancel) {
    registerTool('capsem_request_cancel', {
      description: 'Withdraw your own pending proposal.', effect: 'set',
      input: {
        request_id: requestId,
        observed_revision: z.string().min(1).describe('observed_revision from the proposal or capsem_request_get'),
        reason: z.string().min(1).describe('Why it is withdrawn'),
      },
    }, ({request_id, observed_revision, reason}, options) => hypervisor.requests.resolve(
      request_id, {observed_revision, reason, decision: RequestDecision.CANCEL}, options));
  }
}
