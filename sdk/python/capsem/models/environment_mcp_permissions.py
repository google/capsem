"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict, StrictBool, StrictStr

from .environment_capability_decision import EnvironmentCapabilityDecision
from .model_base import Model


class EnvironmentMcpPermissions(Model):
    nonnullable_optional = frozenset(['default', 'enabled', 'tool_pins', 'tools'])
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    default: EnvironmentCapabilityDecision | None = None
    enabled: StrictBool | None = None
    tool_pins: dict[str, StrictStr] | None = None
    tools: dict[str, EnvironmentCapabilityDecision] | None = None
