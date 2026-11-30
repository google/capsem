// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import {Transport, Method, MediaType, type CallOptions} from "../transport.js";
import type {ImagePullRequest} from "../models/ImagePullRequest.js";
import type {ImagePullResponse} from "../models/ImagePullResponse.js";
import {ImagePullRequestSchema} from "../validation/ImagePullRequest.js";
import {ImagePullResponseSchema} from "../validation/ImagePullResponse.js";

export async function pullImage(
  transport: Transport,
  parameters: {
    "refresh"?: boolean;
    "body": ImagePullRequest;
  },
  options: CallOptions = {},
): Promise<ImagePullResponse> {
  const input = z.object({
  "refresh": z.boolean().exactOptional(),
  "body": z.lazy(() => ImagePullRequestSchema),
}).parse(parameters);
  const payload = await transport.request(Method.POST, "/images/pull", {
    signal: options.signal, timeoutMs: options.timeoutMs ?? Math.max(transport.timeoutMs, 1020000), accept: MediaType.JSON,
    query: {"refresh": input["refresh"]},
    body: JSON.stringify(input.body), contentType: MediaType.JSON,
  });
  return z.lazy(() => ImagePullResponseSchema).parse(JSON.parse(new TextDecoder().decode(payload)));
}
