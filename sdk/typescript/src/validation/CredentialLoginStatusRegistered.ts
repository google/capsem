// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialLoginStatusRegistered} from "../models/CredentialLoginStatusRegistered.js";
import {CredentialInjectResponseSchema} from "./CredentialInjectResponse.js";

export const CredentialLoginStatusRegisteredSchema: z.ZodType<CredentialLoginStatusRegistered> = z.object({
  "credential": z.lazy(() => CredentialInjectResponseSchema),
  "kind": z.literal("registered"),
  "login_id": z.uuid(),
});
