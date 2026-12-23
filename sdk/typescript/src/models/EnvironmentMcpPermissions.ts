// Generated from Capsem OpenAPI. Do not edit.

import type { EnvironmentCapabilityDecision } from "./EnvironmentCapabilityDecision.js";

export interface EnvironmentMcpPermissions {
  "default"?: EnvironmentCapabilityDecision;
  "enabled"?: boolean;
  "tool_pins"?: Record<string, string>;
  "tools"?: Record<string, EnvironmentCapabilityDecision>;
}
