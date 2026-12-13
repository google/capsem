"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr, TypeAdapter

from .._transport import Method, Transport
from ..models.credential_binding_response import CredentialBindingResponse


async def revoke_credential(
    transport: Transport,
    *,
    id: StrictStr,
    request_timeout: float | None = None,
) -> CredentialBindingResponse:
    id = TypeAdapter(StrictStr).validate_python(id)
    payload = await transport.request(
        Method.DELETE, '/credentials/{id}',
        path_parameters={'id': id},
        timeout=request_timeout,
    )
    return TypeAdapter(CredentialBindingResponse).validate_json(payload)
