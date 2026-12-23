/** Static gateway data for the host-tools MCP tests. */

export const vmId = '00000000-0000-4000-8000-0000000000a1';
export const sandbox = {
  available_actions: ['pause', 'stop', 'fork', 'delete'], id: vmId, name: 'demo', pid: 42,
  status: 'Running',
};
export const provision = {
  available_actions: ['pause', 'stop', 'fork', 'delete'], id: vmId, name: 'demo',
  status: 'Running',
};
export const lifecycleSelection = {
  id: vmId, generation: '00000000-0000-4000-8000-000000000001', running: true,
};

/** Canned JSON replies keyed by `METHOD /path`. */
export const routeFixtures: Record<string, object> = {
  [`GET /vms/${vmId}/readiness`]: {selection: lifecycleSelection, startup_timeout_seconds: 0},
  [`POST /vms/${vmId}/start`]: provision,
  [`POST /vms/${vmId}/stop`]: {persistent: false, success: true},
  [`DELETE /vms/${vmId}/delete`]: {success: true},
  [`POST /vms/${vmId}/save`]: {name: 'saved', success: true},
  [`GET /vms/${vmId}/files/list`]: {entries: []},
  [`GET /vms/${vmId}/logs`]: {logs: 'booted'},
  [`GET /vms/${vmId}/timeline`]: {events: []},
  [`GET /vms/${vmId}/history`]: {commands: [], has_more: false, total: 0},
  [`GET /vms/${vmId}/stats/summary`]: {
    allowed_requests: 1, denied_requests: 0, total_estimated_cost: 0,
    total_input_tokens: 0, total_output_tokens: 0, total_requests: 1,
    total_thinking_tokens: 0, total_tool_calls: 0,
  },
  [`GET /vms/${vmId}/stats/detail`]: {
    audit_events: [], body_blobs: {}, credential_events: [], dns_events: [], file_events: [],
    http_events: [], interactions: {bodies: [], items: []}, model_events: [], model_stats: [],
    process_events: [], tool_events: [],
  },
  [`GET /vms/${vmId}/container`]: {image: 'docker://busybox:latest', state: 'running'},
};
