"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr, TypeAdapter

from .._transport import Method, Transport
from ..models.credential_login_request import CredentialLoginRequest
from ..models.credential_login_started import CredentialLoginStarted


async def begin_credential_login(
    transport: Transport,
    *,
    id: StrictStr,
    body: CredentialLoginRequest,
    request_timeout: float | None = None,
) -> CredentialLoginStarted:
    id = TypeAdapter(StrictStr).validate_python(id)
    payload = await transport.request(
        Method.POST, '/vms/{id}/credentials/login',
        path_parameters={'id': id},
        body=body,
        json_body=True,
        timeout=request_timeout,
    )
    return TypeAdapter(CredentialLoginStarted).validate_json(payload)
