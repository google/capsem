import {AgentOperation, type AgentAccessScope} from '@capsem/sdk';

/** Explicit managed capability fixtures; no operator runtime or discovery. */
export const accessId = 'fc120782-2272-4b3d-a2e6-a26ee2f8ab61';
export const capability = 'af'.repeat(32);
export const delegated = {accessId, capability};
export const authorization = (secret = capability): string => `Bearer ${accessId}.${secret}`;
export const environmentId = '00000000-0000-4000-8000-000000000002';
export const fullScope: AgentAccessScope = {
  operations: Object.values(AgentOperation), environment_ids: [environmentId], sessions: [],
};
/** The gateway's answer to `GET /agent-access/list` for this caller. */
export const accessList = (scope: AgentAccessScope = fullScope) => ({
  access: [{id: accessId, scope, expires_at: '2030-01-01T00:00:00Z'}],
});
