"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict

from .credential_http_binding import CredentialHttpBinding
from .model_base import Model, UuidString


class CredentialBindingMetadata(Model):
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    binding: CredentialHttpBinding
    binding_id: UuidString
