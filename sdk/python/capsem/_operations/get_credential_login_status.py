"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr, TypeAdapter

from .._transport import Method, Transport
from ..models.credential_login_status import CredentialLoginStatus


async def get_credential_login_status(
    transport: Transport,
    *,
    id: StrictStr,
    request_timeout: float | None = None,
) -> CredentialLoginStatus:
    id = TypeAdapter(StrictStr).validate_python(id)
    payload = await transport.request(
        Method.GET, '/vms/{id}/credentials/login',
        path_parameters={'id': id},
        timeout=request_timeout,
    )
    return TypeAdapter(CredentialLoginStatus).validate_json(payload)
