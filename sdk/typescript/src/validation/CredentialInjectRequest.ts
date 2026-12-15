// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialInjectRequest} from "../models/CredentialInjectRequest.js";
import {CredentialHttpBindingSchema} from "./CredentialHttpBinding.js";
import {CredentialStorageSchema} from "./CredentialStorage.js";

export const CredentialInjectRequestSchema: z.ZodType<CredentialInjectRequest> = z.strictObject({
  "binding": z.lazy(() => CredentialHttpBindingSchema),
  "binding_id": z.uuid().nullable().exactOptional(),
  "storage": z.lazy(() => CredentialStorageSchema).exactOptional(),
  "value": z.string(),
});
