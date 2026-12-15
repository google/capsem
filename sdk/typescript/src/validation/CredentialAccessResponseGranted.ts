// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialAccessResponseGranted} from "../models/CredentialAccessResponseGranted.js";
import {CredentialHttpBindingSchema} from "./CredentialHttpBinding.js";

export const CredentialAccessResponseGrantedSchema: z.ZodType<CredentialAccessResponseGranted> = z.object({
  "binding": z.lazy(() => CredentialHttpBindingSchema),
  "credential_ref": z.string(),
  "kind": z.literal("granted"),
});
