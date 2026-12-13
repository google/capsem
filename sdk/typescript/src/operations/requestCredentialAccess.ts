// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {CredentialAccessRequest} from "../models/CredentialAccessRequest.js";
import type {CredentialAccessResponse} from "../models/CredentialAccessResponse.js";
import {CredentialAccessRequestSchema} from "../validation/CredentialAccessRequest.js";
import {CredentialAccessResponseSchema} from "../validation/CredentialAccessResponse.js";

export async function requestCredentialAccess(
  transport: Transport,
  parameters: {
    "id": string;
    "body": CredentialAccessRequest;
  },
  options: CallOptions = {},
): Promise<CredentialAccessResponse> {
  const input = z.object({
  "id": z.string(),
  "body": z.lazy(() => CredentialAccessRequestSchema),
}).parse(parameters);
  const payload = await transport.request(Method.POST, "/vms/{id}/credentials/request", {
    signal: options.signal, timeoutMs: options.timeoutMs, accept: MediaType.JSON,
    parameters: {"id": input["id"]},
    body: JSON.stringify(input.body), contentType: MediaType.JSON,
  });
  return z.lazy(() => CredentialAccessResponseSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
