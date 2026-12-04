// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {EnvironmentApplyIntent} from "../models/EnvironmentApplyIntent.js";
import type {EnvironmentApplyResponse} from "../models/EnvironmentApplyResponse.js";
import {EnvironmentApplyIntentSchema} from "../validation/EnvironmentApplyIntent.js";
import {EnvironmentApplyResponseSchema} from "../validation/EnvironmentApplyResponse.js";

export async function applyEnvironment(
  transport: Transport,
  parameters: {
    "id": string;
    "preview"?: boolean;
    "body": EnvironmentApplyIntent;
  },
  options: CallOptions = {},
): Promise<EnvironmentApplyResponse> {
  const input = z.object({
  "id": z.string(),
  "preview": z.boolean().exactOptional(),
  "body": z.lazy(() => EnvironmentApplyIntentSchema),
}).parse(parameters);
  const payload = await transport.request(Method.POST, "/environments/{id}/apply", {
    signal: options.signal, timeoutMs: options.timeoutMs ?? Math.max(transport.timeoutMs, 1020000), accept: MediaType.JSON,
    parameters: {"id": input["id"]},
    query: {"preview": input["preview"]},
    body: JSON.stringify(input.body), contentType: MediaType.JSON,
  });
  return z.lazy(() => EnvironmentApplyResponseSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
