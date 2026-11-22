// Generated from Capsem OpenAPI. Do not edit.

import type { EnvironmentImageUpdatePolicy } from "./EnvironmentImageUpdatePolicy.js";

export interface EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionImage {
  "reference": string;
  "resolved_digest": string;
  "resolved_version"?: string | null;
  "update_policy"?: EnvironmentImageUpdatePolicy;
}
