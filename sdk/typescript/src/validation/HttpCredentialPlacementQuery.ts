// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {HttpCredentialPlacementQuery} from "../models/HttpCredentialPlacementQuery.js";

export const HttpCredentialPlacementQuerySchema: z.ZodType<HttpCredentialPlacementQuery> = z.object({
  "kind": z.literal("query"),
  "name": z.string(),
});
