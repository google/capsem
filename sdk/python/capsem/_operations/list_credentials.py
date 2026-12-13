"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import TypeAdapter

from .._transport import Method, Transport
from ..models.credential_inventory_response import CredentialInventoryResponse


async def list_credentials(
    transport: Transport,
    *,
    request_timeout: float | None = None,
) -> CredentialInventoryResponse:
    payload = await transport.request(
        Method.GET, '/credentials',
        timeout=request_timeout,
    )
    return TypeAdapter(CredentialInventoryResponse).validate_json(payload)
