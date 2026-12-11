// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {EnvironmentImage} from "../models/EnvironmentImage.js";
import {EnvironmentImageUpdateConstraintSchema} from "./EnvironmentImageUpdateConstraint.js";
import {EnvironmentImageUpdatePolicySchema} from "./EnvironmentImageUpdatePolicy.js";

export const EnvironmentImageSchema: z.ZodType<EnvironmentImage> = z.strictObject({
  "auto_update": z.union([z.null(), z.lazy(() => EnvironmentImageUpdateConstraintSchema)]).exactOptional(),
  "reference": z.string(),
  "resolved_digest": z.string(),
  "resolved_version": z.string().nullable().exactOptional(),
  "update_policy": z.lazy(() => EnvironmentImageUpdatePolicySchema).exactOptional(),
});
