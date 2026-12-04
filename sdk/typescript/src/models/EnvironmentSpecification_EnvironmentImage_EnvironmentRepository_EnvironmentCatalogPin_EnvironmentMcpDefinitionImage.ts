// Generated from Capsem OpenAPI. Do not edit.

import type { EnvironmentImageUpdateConstraint } from "./EnvironmentImageUpdateConstraint.js";
import type { EnvironmentImageUpdatePolicy } from "./EnvironmentImageUpdatePolicy.js";

export interface EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionImage {
  "auto_update"?: null | EnvironmentImageUpdateConstraint;
  "reference": string;
  "resolved_digest": string;
  "resolved_version"?: string | null;
  "update_policy"?: EnvironmentImageUpdatePolicy;
}
