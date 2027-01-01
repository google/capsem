// Generated from Capsem OpenAPI. Do not edit.

import type { VmMcpServerKind } from "./VmMcpServerKind.js";

export interface VmMcpServer {
  "connected": boolean;
  "enabled": boolean;
  "error"?: string | null;
  "kind": VmMcpServerKind;
  "name": string;
  "tool_count": number;
}
