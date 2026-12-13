"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import Annotated

from pydantic import ConfigDict, Field, StrictInt, StrictStr

from .model_base import Model, UuidString


class CredentialLoginStarted(Model):
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    expires_in_seconds: Annotated[StrictInt, Field(ge=0)]
    login_id: UuidString
    ticket: StrictStr
