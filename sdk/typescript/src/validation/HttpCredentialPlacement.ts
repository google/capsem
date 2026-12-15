// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {HttpCredentialPlacement} from "../models/HttpCredentialPlacement.js";
import {HttpCredentialPlacementHeaderSchema} from "./HttpCredentialPlacementHeader.js";
import {HttpCredentialPlacementQuerySchema} from "./HttpCredentialPlacementQuery.js";

export const HttpCredentialPlacementSchema: z.ZodType<HttpCredentialPlacement> = z.union([z.lazy(() => HttpCredentialPlacementHeaderSchema), z.lazy(() => HttpCredentialPlacementQuerySchema)]);
