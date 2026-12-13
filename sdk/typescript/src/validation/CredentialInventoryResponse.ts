// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialInventoryResponse} from "../models/CredentialInventoryResponse.js";
import {CredentialBindingMetadataSchema} from "./CredentialBindingMetadata.js";

export const CredentialInventoryResponseSchema: z.ZodType<CredentialInventoryResponse> = z.strictObject({
  "bindings": z.array(z.lazy(() => CredentialBindingMetadataSchema)),
});
