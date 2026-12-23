"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr, TypeAdapter

from .._transport import Method, Transport
from ..models.environment_mutation_response import EnvironmentMutationResponse


async def get_request_status(
    transport: Transport,
    *,
    id: StrictStr,
    request_timeout: float | None = None,
) -> EnvironmentMutationResponse:
    id = TypeAdapter(StrictStr).validate_python(id)
    payload = await transport.request(
        Method.GET, '/requests/{id}/status',
        path_parameters={'id': id},
        timeout=request_timeout,
    )
    return TypeAdapter(EnvironmentMutationResponse).validate_json(payload)
