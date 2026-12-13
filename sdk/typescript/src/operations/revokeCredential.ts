// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {CredentialBindingResponse} from "../models/CredentialBindingResponse.js";
import {CredentialBindingResponseSchema} from "../validation/CredentialBindingResponse.js";

export async function revokeCredential(
  transport: Transport,
  parameters: {
    "id": string;
  },
  options: CallOptions = {},
): Promise<CredentialBindingResponse> {
  const input = z.object({
  "id": z.string(),
}).parse(parameters);
  const payload = await transport.request(Method.DELETE, "/credentials/{id}", {
    signal: options.signal, timeoutMs: options.timeoutMs, accept: MediaType.JSON,
    parameters: {"id": input["id"]},
  });
  return z.lazy(() => CredentialBindingResponseSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
