"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr

from .model_base import Model, UuidString


class VmMcpRefreshResponse(Model):
    owner_generation: UuidString
    server_id: StrictStr
    vm_id: StrictStr
