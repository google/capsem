"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import Literal

from pydantic import StrictStr

from .model_base import Model


class HttpCredentialPlacementHeader(Model):
    kind: Literal["header"]
    name: StrictStr
