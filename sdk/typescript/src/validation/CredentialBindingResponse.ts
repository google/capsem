// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialBindingResponse} from "../models/CredentialBindingResponse.js";

export const CredentialBindingResponseSchema: z.ZodType<CredentialBindingResponse> = z.strictObject({
  "binding_id": z.uuid(),
});
