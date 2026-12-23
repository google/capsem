// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {AgentAccessListResponse} from "../models/AgentAccessListResponse.js";
import {AgentAccessListResponseSchema} from "../validation/AgentAccessListResponse.js";

export async function listAgentAccess(
  transport: Transport,
  options: CallOptions = {},
): Promise<AgentAccessListResponse> {
  const payload = await transport.request(Method.GET, "/agent-access/list", {
    signal: options.signal, timeoutMs: options.timeoutMs, accept: MediaType.JSON,
  });
  return z.lazy(() => AgentAccessListResponseSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
