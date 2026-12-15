// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialBindingMetadata} from "../models/CredentialBindingMetadata.js";
import {CredentialHttpBindingSchema} from "./CredentialHttpBinding.js";

export const CredentialBindingMetadataSchema: z.ZodType<CredentialBindingMetadata> = z.strictObject({
  "binding": z.lazy(() => CredentialHttpBindingSchema),
  "binding_id": z.uuid(),
});
