// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {CredentialLoginRequest} from "../models/CredentialLoginRequest.js";
import type {CredentialLoginStarted} from "../models/CredentialLoginStarted.js";
import {CredentialLoginRequestSchema} from "../validation/CredentialLoginRequest.js";
import {CredentialLoginStartedSchema} from "../validation/CredentialLoginStarted.js";

export async function beginCredentialLogin(
  transport: Transport,
  parameters: {
    "id": string;
    "body": CredentialLoginRequest;
  },
  options: CallOptions = {},
): Promise<CredentialLoginStarted> {
  const input = z.object({
  "id": z.string(),
  "body": z.lazy(() => CredentialLoginRequestSchema),
}).parse(parameters);
  const payload = await transport.request(Method.POST, "/vms/{id}/credentials/login", {
    signal: options.signal, timeoutMs: options.timeoutMs, accept: MediaType.JSON,
    parameters: {"id": input["id"]},
    body: JSON.stringify(input.body), contentType: MediaType.JSON,
  });
  return z.lazy(() => CredentialLoginStartedSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
