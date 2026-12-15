// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {EnvironmentSavedSettingChange} from "../models/EnvironmentSavedSettingChange.js";
import {EnvironmentSavedChangeTimingSchema} from "./EnvironmentSavedChangeTiming.js";

export const EnvironmentSavedSettingChangeSchema: z.ZodType<EnvironmentSavedSettingChange> = z.strictObject({
  "setting": z.string(),
  "timing": z.lazy(() => EnvironmentSavedChangeTimingSchema),
});
