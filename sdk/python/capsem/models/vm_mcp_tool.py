"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import StrictStr

from .model_base import JsonValue, Model
from .vm_mcp_definition_pin import VmMcpDefinitionPin


class VmMcpTool(Model):
    annotations: JsonValue = None
    definition_digest: StrictStr
    definition_pin: VmMcpDefinitionPin
    description: StrictStr | None = None
    input_schema: JsonValue
    namespaced_name: StrictStr
    original_name: StrictStr
