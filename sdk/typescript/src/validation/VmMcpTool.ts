// Generated from Capsem OpenAPI. Do not edit.

import {z} from "zod";
import type {VmMcpTool} from "../models/VmMcpTool.js";
import {VmMcpDefinitionPinSchema} from "./VmMcpDefinitionPin.js";

export const VmMcpToolSchema: z.ZodType<VmMcpTool> = z.object({
  "annotations": z.json().exactOptional(),
  "definition_digest": z.string(),
  "definition_pin": z.lazy(() => VmMcpDefinitionPinSchema),
  "description": z.string().nullable().exactOptional(),
  "input_schema": z.json(),
  "namespaced_name": z.string(),
  "original_name": z.string(),
});
