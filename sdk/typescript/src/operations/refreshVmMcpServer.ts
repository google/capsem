// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {VmMcpRefreshResponse} from "../models/VmMcpRefreshResponse.js";
import {VmMcpRefreshResponseSchema} from "../validation/VmMcpRefreshResponse.js";

export async function refreshVmMcpServer(
  transport: Transport,
  parameters: {
    "id": string;
    "server_id": string;
  },
  options: CallOptions = {},
): Promise<VmMcpRefreshResponse> {
  const input = z.object({
  "id": z.string(),
  "server_id": z.string(),
}).parse(parameters);
  const payload = await transport.request(Method.POST, "/vms/{id}/mcps/{server_id}/refresh", {
    signal: options.signal, timeoutMs: options.timeoutMs, accept: MediaType.JSON,
    parameters: {"id": input["id"], "server_id": input["server_id"]},
  });
  return z.lazy(() => VmMcpRefreshResponseSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
