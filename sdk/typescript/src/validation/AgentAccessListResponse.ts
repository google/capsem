// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {AgentAccessListResponse} from "../models/AgentAccessListResponse.js";
import {AgentAccessSummarySchema} from "./AgentAccessSummary.js";

export const AgentAccessListResponseSchema: z.ZodType<AgentAccessListResponse> = z.strictObject({
  "access": z.array(z.lazy(() => AgentAccessSummarySchema)),
});
