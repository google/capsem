"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict

from .credential_http_binding import CredentialHttpBinding
from .credential_storage import CredentialStorage
from .model_base import Model, UuidString


class CredentialLoginRequest(Model):
    nonnullable_optional = frozenset(['storage'])
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    binding: CredentialHttpBinding
    binding_id: UuidString | None = None
    storage: CredentialStorage | None = None
