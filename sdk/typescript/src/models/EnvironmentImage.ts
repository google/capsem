// Generated from Capsem OpenAPI. Do not edit.

import type { EnvironmentImageUpdatePolicy } from "./EnvironmentImageUpdatePolicy.js";

export interface EnvironmentImage {
  "reference": string;
  "resolved_digest": string;
  "resolved_version"?: string | null;
  "update_policy"?: EnvironmentImageUpdatePolicy;
}
