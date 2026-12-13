"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr, TypeAdapter

from .._transport import Method, Transport
from ..models.credential_access_request import CredentialAccessRequest
from ..models.credential_access_response import CredentialAccessResponse


async def request_credential_access(
    transport: Transport,
    *,
    id: StrictStr,
    body: CredentialAccessRequest,
    request_timeout: float | None = None,
) -> CredentialAccessResponse:
    id = TypeAdapter(StrictStr).validate_python(id)
    payload = await transport.request(
        Method.POST, '/vms/{id}/credentials/request',
        path_parameters={'id': id},
        body=body,
        json_body=True,
        timeout=request_timeout,
    )
    return TypeAdapter(CredentialAccessResponse).validate_json(payload)
