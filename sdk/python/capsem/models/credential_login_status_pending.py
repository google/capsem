"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import Literal

from .model_base import Model, UuidString


class CredentialLoginStatusPending(Model):
    kind: Literal["pending"]
    login_id: UuidString
