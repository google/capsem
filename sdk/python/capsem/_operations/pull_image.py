"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictBool, TypeAdapter

from .._transport import Method, Transport
from ..models.image_pull_request import ImagePullRequest
from ..models.image_pull_response import ImagePullResponse


async def pull_image(
    transport: Transport,
    *,
    refresh: StrictBool | None = None,
    body: ImagePullRequest,
    request_timeout: float | None = None,
) -> ImagePullResponse:
    refresh = TypeAdapter(StrictBool | None).validate_python(refresh)
    payload = await transport.request(
        Method.POST, '/images/pull',
        query={'refresh': refresh},
        body=body,
        json_body=True,
        timeout=request_timeout if request_timeout is not None else max(transport.timeout, 1020.0),
    )
    return TypeAdapter(ImagePullResponse).validate_json(payload)
