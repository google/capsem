// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {CredentialLoginStatus} from "../models/CredentialLoginStatus.js";
import {CredentialLoginStatusSchema} from "../validation/CredentialLoginStatus.js";

export async function getCredentialLoginStatus(
  transport: Transport,
  parameters: {
    "id": string;
  },
  options: CallOptions = {},
): Promise<CredentialLoginStatus> {
  const input = z.object({
  "id": z.string(),
}).parse(parameters);
  const payload = await transport.request(Method.GET, "/vms/{id}/credentials/login", {
    signal: options.signal, timeoutMs: options.timeoutMs, accept: MediaType.JSON,
    parameters: {"id": input["id"]},
  });
  return z.lazy(() => CredentialLoginStatusSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
