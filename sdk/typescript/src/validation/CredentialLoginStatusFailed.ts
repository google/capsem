// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialLoginStatusFailed} from "../models/CredentialLoginStatusFailed.js";

export const CredentialLoginStatusFailedSchema: z.ZodType<CredentialLoginStatusFailed> = z.object({
  "kind": z.literal("failed"),
  "login_id": z.uuid(),
});
