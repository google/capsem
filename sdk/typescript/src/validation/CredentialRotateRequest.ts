// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialRotateRequest} from "../models/CredentialRotateRequest.js";

export const CredentialRotateRequestSchema: z.ZodType<CredentialRotateRequest> = z.strictObject({
  "value": z.string(),
});
