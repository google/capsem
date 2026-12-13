"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict

from .credential_binding_metadata import CredentialBindingMetadata
from .model_base import Model


class CredentialInventoryResponse(Model):
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    bindings: list[CredentialBindingMetadata]
