// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {EnvironmentSecretBinding} from "../models/EnvironmentSecretBinding.js";
import {EnvironmentSecretSandboxSchema} from "./EnvironmentSecretSandbox.js";

export const EnvironmentSecretBindingSchema: z.ZodType<EnvironmentSecretBinding> = z.strictObject({
  "binding_id": z.string(),
  "env_name": z.string().nullable().exactOptional(),
  "sandbox": z.union([z.null(), z.lazy(() => EnvironmentSecretSandboxSchema)]).exactOptional(),
});
