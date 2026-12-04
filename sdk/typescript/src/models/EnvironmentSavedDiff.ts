// Generated from Capsem OpenAPI. Do not edit.

import type { EnvironmentRevisionReference } from "./EnvironmentRevisionReference.js";
import type { EnvironmentSavedSettingChange } from "./EnvironmentSavedSettingChange.js";

export interface EnvironmentSavedDiff {
  "base": EnvironmentRevisionReference;
  "changes": Array<EnvironmentSavedSettingChange>;
}
