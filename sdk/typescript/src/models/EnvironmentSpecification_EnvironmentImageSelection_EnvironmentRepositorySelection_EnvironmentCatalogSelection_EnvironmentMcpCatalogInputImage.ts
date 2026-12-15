// Generated from Capsem OpenAPI. Do not edit.

import type { EnvironmentImageUpdateConstraint } from "./EnvironmentImageUpdateConstraint.js";
import type { EnvironmentImageUpdatePolicy } from "./EnvironmentImageUpdatePolicy.js";

export interface EnvironmentSpecification_EnvironmentImageSelection_EnvironmentRepositorySelection_EnvironmentCatalogSelection_EnvironmentMcpCatalogInputImage {
  "auto_update"?: null | EnvironmentImageUpdateConstraint;
  "reference": string;
  "update_policy"?: EnvironmentImageUpdatePolicy;
}
