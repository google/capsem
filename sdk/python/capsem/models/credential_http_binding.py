"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict, StrictStr

from .http_credential_placement import HttpCredentialPlacement
from .model_base import Model


class CredentialHttpBinding(Model):
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    origin: StrictStr
    placement: HttpCredentialPlacement
