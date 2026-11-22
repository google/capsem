"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr, TypeAdapter

from .._transport import Method, Transport
from ..models.vm_mcp_refresh_response import VmMcpRefreshResponse


async def refresh_vm_mcp_server(
    transport: Transport,
    *,
    id: StrictStr,
    server_id: StrictStr,
    request_timeout: float | None = None,
) -> VmMcpRefreshResponse:
    id = TypeAdapter(StrictStr).validate_python(id)
    server_id = TypeAdapter(StrictStr).validate_python(server_id)
    payload = await transport.request(
        Method.POST, '/vms/{id}/mcps/{server_id}/refresh',
        path_parameters={'id': id, 'server_id': server_id},
        timeout=request_timeout,
    )
    return TypeAdapter(VmMcpRefreshResponse).validate_json(payload)
