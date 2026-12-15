// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {HttpCredentialPlacementHeader} from "../models/HttpCredentialPlacementHeader.js";

export const HttpCredentialPlacementHeaderSchema: z.ZodType<HttpCredentialPlacementHeader> = z.object({
  "kind": z.literal("header"),
  "name": z.string(),
});
