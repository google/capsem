// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialAccessResponse} from "../models/CredentialAccessResponse.js";
import {CredentialAccessResponseGrantedSchema} from "./CredentialAccessResponseGranted.js";
import {CredentialAccessResponseReviewSchema} from "./CredentialAccessResponseReview.js";

export const CredentialAccessResponseSchema: z.ZodType<CredentialAccessResponse> = z.union([z.lazy(() => CredentialAccessResponseGrantedSchema), z.lazy(() => CredentialAccessResponseReviewSchema)]);
