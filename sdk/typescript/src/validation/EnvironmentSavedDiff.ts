// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {EnvironmentSavedDiff} from "../models/EnvironmentSavedDiff.js";
import {EnvironmentRevisionReferenceSchema} from "./EnvironmentRevisionReference.js";
import {EnvironmentSavedSettingChangeSchema} from "./EnvironmentSavedSettingChange.js";

export const EnvironmentSavedDiffSchema: z.ZodType<EnvironmentSavedDiff> = z.strictObject({
  "base": z.lazy(() => EnvironmentRevisionReferenceSchema),
  "changes": z.array(z.lazy(() => EnvironmentSavedSettingChangeSchema)),
});
