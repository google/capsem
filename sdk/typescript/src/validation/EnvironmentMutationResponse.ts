// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {EnvironmentMutationResponse} from "../models/EnvironmentMutationResponse.js";
import {EnvironmentRevisionReferenceSchema} from "./EnvironmentRevisionReference.js";
import {EnvironmentSavedDiffSchema} from "./EnvironmentSavedDiff.js";
import {RequestApplicationStateSchema} from "./RequestApplicationState.js";
import {RequestStateSchema} from "./RequestState.js";

export const EnvironmentMutationResponseSchema: z.ZodType<EnvironmentMutationResponse> = z.strictObject({
  "application": z.lazy(() => RequestApplicationStateSchema),
  "application_error": z.string().nullable().exactOptional(),
  "decision": z.lazy(() => RequestStateSchema),
  "environment_id": z.uuid(),
  "observed_revision": z.string().nullable().exactOptional(),
  "request_id": z.uuid(),
  "result": z.union([z.null(), z.lazy(() => EnvironmentRevisionReferenceSchema)]).exactOptional(),
  "saved_diff": z.union([z.null(), z.lazy(() => EnvironmentSavedDiffSchema)]).exactOptional(),
});
