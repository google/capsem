// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {CredentialBindingResponse} from "../models/CredentialBindingResponse.js";
import type {CredentialRotateRequest} from "../models/CredentialRotateRequest.js";
import {CredentialBindingResponseSchema} from "../validation/CredentialBindingResponse.js";
import {CredentialRotateRequestSchema} from "../validation/CredentialRotateRequest.js";

export async function rotateCredential(
  transport: Transport,
  parameters: {
    "id": string;
    "body": CredentialRotateRequest;
  },
  options: CallOptions = {},
): Promise<CredentialBindingResponse> {
  const input = z.object({
  "id": z.string(),
  "body": z.lazy(() => CredentialRotateRequestSchema),
}).parse(parameters);
  const payload = await transport.request(Method.POST, "/credentials/{id}/rotate", {
    signal: options.signal, timeoutMs: options.timeoutMs, accept: MediaType.JSON,
    parameters: {"id": input["id"]},
    body: JSON.stringify(input.body), contentType: MediaType.JSON,
  });
  return z.lazy(() => CredentialBindingResponseSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
