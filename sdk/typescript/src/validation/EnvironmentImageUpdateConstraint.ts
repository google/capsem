// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {EnvironmentImageUpdateConstraint} from "../models/EnvironmentImageUpdateConstraint.js";

export const EnvironmentImageUpdateConstraintSchema: z.ZodType<EnvironmentImageUpdateConstraint> = z.strictObject({
  "max_version": z.string(),
  "repository": z.string(),
});
