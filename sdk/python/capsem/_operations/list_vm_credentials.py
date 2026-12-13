"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr, TypeAdapter

from .._transport import Method, Transport
from ..models.credential_inventory_response import CredentialInventoryResponse


async def list_vm_credentials(
    transport: Transport,
    *,
    id: StrictStr,
    request_timeout: float | None = None,
) -> CredentialInventoryResponse:
    id = TypeAdapter(StrictStr).validate_python(id)
    payload = await transport.request(
        Method.GET, '/vms/{id}/credentials',
        path_parameters={'id': id},
        timeout=request_timeout,
    )
    return TypeAdapter(CredentialInventoryResponse).validate_json(payload)
