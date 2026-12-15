// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {EnvironmentSecretSandbox} from "../models/EnvironmentSecretSandbox.js";

export const EnvironmentSecretSandboxSchema: z.ZodType<EnvironmentSecretSandbox> = z.strictObject({
  "generation": z.uuid(),
  "session_id": z.uuid(),
});
