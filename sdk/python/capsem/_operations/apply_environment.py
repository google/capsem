"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictBool, StrictStr, TypeAdapter

from .._transport import Method, Transport
from ..models.environment_apply_intent import EnvironmentApplyIntent
from ..models.environment_apply_response import EnvironmentApplyResponse


async def apply_environment(
    transport: Transport,
    *,
    id: StrictStr,
    preview: StrictBool | None = None,
    body: EnvironmentApplyIntent,
    request_timeout: float | None = None,
) -> EnvironmentApplyResponse:
    id = TypeAdapter(StrictStr).validate_python(id)
    preview = TypeAdapter(StrictBool | None).validate_python(preview)
    payload = await transport.request(
        Method.POST, '/environments/{id}/apply',
        path_parameters={'id': id},
        query={'preview': preview},
        body=body,
        json_body=True,
        timeout=request_timeout if request_timeout is not None else max(transport.timeout, 1020.0),
    )
    return TypeAdapter(EnvironmentApplyResponse).validate_json(payload)
