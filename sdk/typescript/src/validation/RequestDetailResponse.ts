// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {RequestDetailResponse} from "../models/RequestDetailResponse.js";
import {CredentialBindingMetadataSchema} from "./CredentialBindingMetadata.js";
import {EnvironmentReviewContentSchema} from "./EnvironmentReviewContent.js";
import {EnvironmentSandboxTargetSchema} from "./EnvironmentSandboxTarget.js";
import {RequestDecisionDetailsSchema} from "./RequestDecisionDetails.js";
import {RequestSummarySchema} from "./RequestSummary.js";
import {RequestTargetApplicationSchema} from "./RequestTargetApplication.js";

export const RequestDetailResponseSchema: z.ZodType<RequestDetailResponse> = z.strictObject({
  "applications": z.array(z.lazy(() => RequestTargetApplicationSchema)).exactOptional(),
  "base": z.union([z.null(), z.lazy(() => EnvironmentReviewContentSchema)]).exactOptional(),
  "credential_registration": z.union([z.null(), z.lazy(() => CredentialBindingMetadataSchema)]).exactOptional(),
  "disposition": z.union([z.null(), z.lazy(() => RequestDecisionDetailsSchema)]).exactOptional(),
  "observed_revision": z.string(),
  "proposed": z.lazy(() => EnvironmentReviewContentSchema),
  "restart_required": z.boolean().nullable().exactOptional(),
  "summary": z.lazy(() => RequestSummarySchema),
  "targets": z.array(z.lazy(() => EnvironmentSandboxTargetSchema)),
});
