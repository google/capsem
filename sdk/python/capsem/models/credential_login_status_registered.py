"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import Literal

from .credential_inject_response import CredentialInjectResponse
from .model_base import Model, UuidString


class CredentialLoginStatusRegistered(Model):
    credential: CredentialInjectResponse
    kind: Literal["registered"]
    login_id: UuidString
