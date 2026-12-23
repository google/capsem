// Generated from Capsem OpenAPI. Do not edit.

import type { JSONType } from "zod";
import type { VmMcpDefinitionPin } from "./VmMcpDefinitionPin.js";

export interface VmMcpTool {
  "annotations"?: JSONType;
  "definition_digest": string;
  "definition_pin": VmMcpDefinitionPin;
  "description"?: string | null;
  "input_schema": JSONType;
  "namespaced_name": string;
  "original_name": string;
}
