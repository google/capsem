// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialHttpBinding} from "../models/CredentialHttpBinding.js";
import {HttpCredentialPlacementSchema} from "./HttpCredentialPlacement.js";

export const CredentialHttpBindingSchema: z.ZodType<CredentialHttpBinding> = z.strictObject({
  "origin": z.string(),
  "placement": z.lazy(() => HttpCredentialPlacementSchema),
});
