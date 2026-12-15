"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr, TypeAdapter

from .._transport import Method, Transport
from ..models.credential_binding_response import CredentialBindingResponse
from ..models.credential_rotate_request import CredentialRotateRequest


async def rotate_credential(
    transport: Transport,
    *,
    id: StrictStr,
    body: CredentialRotateRequest,
    request_timeout: float | None = None,
) -> CredentialBindingResponse:
    id = TypeAdapter(StrictStr).validate_python(id)
    payload = await transport.request(
        Method.POST, '/credentials/{id}/rotate',
        path_parameters={'id': id},
        body=body,
        json_body=True,
        timeout=request_timeout,
    )
    return TypeAdapter(CredentialBindingResponse).validate_json(payload)
