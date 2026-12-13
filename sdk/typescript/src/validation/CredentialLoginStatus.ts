// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {CredentialLoginStatus} from "../models/CredentialLoginStatus.js";
import {CredentialLoginStatusFailedSchema} from "./CredentialLoginStatusFailed.js";
import {CredentialLoginStatusPendingSchema} from "./CredentialLoginStatusPending.js";
import {CredentialLoginStatusRegisteredSchema} from "./CredentialLoginStatusRegistered.js";

export const CredentialLoginStatusSchema: z.ZodType<CredentialLoginStatus> = z.union([z.lazy(() => CredentialLoginStatusPendingSchema), z.lazy(() => CredentialLoginStatusRegisteredSchema), z.lazy(() => CredentialLoginStatusFailedSchema)]);
