// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialAccessResponseReview} from "../models/CredentialAccessResponseReview.js";
import {EnvironmentMutationResponseSchema} from "./EnvironmentMutationResponse.js";

export const CredentialAccessResponseReviewSchema: z.ZodType<CredentialAccessResponseReview> = z.object({
  "kind": z.literal("review"),
  "request": z.lazy(() => EnvironmentMutationResponseSchema),
});
