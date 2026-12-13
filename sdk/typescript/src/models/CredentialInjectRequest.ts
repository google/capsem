// Generated from Capsem OpenAPI. Do not edit.

import type { CredentialHttpBinding } from "./CredentialHttpBinding.js";
import type { CredentialStorage } from "./CredentialStorage.js";

export interface CredentialInjectRequest {
  "binding": CredentialHttpBinding;
  "binding_id"?: string | null;
  "storage"?: CredentialStorage;
  "value": string;
}
