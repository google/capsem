// Generated from Capsem OpenAPI. Do not edit.

import type { EnvironmentImageUpdateConstraint } from "./EnvironmentImageUpdateConstraint.js";
import type { EnvironmentImageUpdatePolicy } from "./EnvironmentImageUpdatePolicy.js";

export interface EnvironmentImage {
  "auto_update"?: null | EnvironmentImageUpdateConstraint;
  "reference": string;
  "resolved_digest": string;
  "resolved_version"?: string | null;
  "update_policy"?: EnvironmentImageUpdatePolicy;
}
