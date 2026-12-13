"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import TypeAlias

from .http_credential_placement_header import HttpCredentialPlacementHeader
from .http_credential_placement_query import HttpCredentialPlacementQuery

HttpCredentialPlacement: TypeAlias = HttpCredentialPlacementHeader | HttpCredentialPlacementQuery
