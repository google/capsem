"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import TypeAdapter

from .._transport import Method, Transport
from ..models.agent_access_list_response import AgentAccessListResponse


async def list_agent_access(
    transport: Transport,
    *,
    request_timeout: float | None = None,
) -> AgentAccessListResponse:
    payload = await transport.request(
        Method.GET, '/agent-access/list',
        timeout=request_timeout,
    )
    return TypeAdapter(AgentAccessListResponse).validate_json(payload)
