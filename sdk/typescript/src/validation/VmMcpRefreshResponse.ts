// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {VmMcpRefreshResponse} from "../models/VmMcpRefreshResponse.js";

export const VmMcpRefreshResponseSchema: z.ZodType<VmMcpRefreshResponse> = z.object({
  "owner_generation": z.uuid(),
  "server_id": z.string(),
  "vm_id": z.string(),
});
