// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialLoginRequest} from "../models/CredentialLoginRequest.js";
import {CredentialHttpBindingSchema} from "./CredentialHttpBinding.js";
import {CredentialStorageSchema} from "./CredentialStorage.js";

export const CredentialLoginRequestSchema: z.ZodType<CredentialLoginRequest> = z.strictObject({
  "binding": z.lazy(() => CredentialHttpBindingSchema),
  "binding_id": z.uuid().nullable().exactOptional(),
  "storage": z.lazy(() => CredentialStorageSchema).exactOptional(),
});
