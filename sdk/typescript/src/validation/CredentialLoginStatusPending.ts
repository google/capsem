// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialLoginStatusPending} from "../models/CredentialLoginStatusPending.js";

export const CredentialLoginStatusPendingSchema: z.ZodType<CredentialLoginStatusPending> = z.object({
  "kind": z.literal("pending"),
  "login_id": z.uuid(),
});
