"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import Literal

from pydantic import StrictStr

from .credential_http_binding import CredentialHttpBinding
from .model_base import Model


class CredentialAccessResponseGranted(Model):
    binding: CredentialHttpBinding
    credential_ref: StrictStr
    kind: Literal["granted"]
