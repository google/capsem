// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {EnvironmentApplyIntent} from "../models/EnvironmentApplyIntent.js";
import {EnvironmentApplyPreviewRequestSchema} from "./EnvironmentApplyPreviewRequest.js";
import {EnvironmentApplyRequestSchema} from "./EnvironmentApplyRequest.js";

export const EnvironmentApplyIntentSchema: z.ZodType<EnvironmentApplyIntent> = z.union([z.lazy(() => EnvironmentApplyRequestSchema), z.lazy(() => EnvironmentApplyPreviewRequestSchema)]);
