// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialLoginStarted} from "../models/CredentialLoginStarted.js";

export const CredentialLoginStartedSchema: z.ZodType<CredentialLoginStarted> = z.strictObject({
  "expires_in_seconds": z.int().min(0),
  "login_id": z.uuid(),
  "ticket": z.string(),
});
