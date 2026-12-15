// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialAccessRequest} from "../models/CredentialAccessRequest.js";
import {CredentialHttpBindingSchema} from "./CredentialHttpBinding.js";

export const CredentialAccessRequestSchema: z.ZodType<CredentialAccessRequest> = z.strictObject({
  "binding": z.union([z.null(), z.lazy(() => CredentialHttpBindingSchema)]).exactOptional(),
  "binding_id": z.uuid().nullable().exactOptional(),
});
