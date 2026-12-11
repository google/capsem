// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {EnvironmentApplyResponse} from "../models/EnvironmentApplyResponse.js";
import {EnvironmentApplyPreviewResponseSchema} from "./EnvironmentApplyPreviewResponse.js";
import {EnvironmentMutationResponseSchema} from "./EnvironmentMutationResponse.js";

export const EnvironmentApplyResponseSchema: z.ZodType<EnvironmentApplyResponse> = z.union([z.lazy(() => EnvironmentMutationResponseSchema), z.lazy(() => EnvironmentApplyPreviewResponseSchema)]);
