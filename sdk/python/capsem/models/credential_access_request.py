"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict

from .credential_http_binding import CredentialHttpBinding
from .model_base import Model, UuidString


class CredentialAccessRequest(Model):
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    binding: CredentialHttpBinding | None = None
    binding_id: UuidString | None = None
