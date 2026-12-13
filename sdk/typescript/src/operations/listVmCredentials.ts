// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {CredentialInventoryResponse} from "../models/CredentialInventoryResponse.js";
import {CredentialInventoryResponseSchema} from "../validation/CredentialInventoryResponse.js";

export async function listVmCredentials(
  transport: Transport,
  parameters: {
    "id": string;
  },
  options: CallOptions = {},
): Promise<CredentialInventoryResponse> {
  const input = z.object({
  "id": z.string(),
}).parse(parameters);
  const payload = await transport.request(Method.GET, "/vms/{id}/credentials", {
    signal: options.signal, timeoutMs: options.timeoutMs, accept: MediaType.JSON,
    parameters: {"id": input["id"]},
  });
  return z.lazy(() => CredentialInventoryResponseSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
