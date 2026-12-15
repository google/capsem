"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict, Field, StrictStr

from .model_base import Model


class CredentialRotateRequest(Model):
    private_input = True
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid", hide_input_in_errors=True)
    value: StrictStr = Field(repr=False)
