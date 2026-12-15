"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import TypeAlias

from .environment_apply_preview_request import EnvironmentApplyPreviewRequest
from .environment_apply_request import EnvironmentApplyRequest

EnvironmentApplyIntent: TypeAlias = EnvironmentApplyRequest | EnvironmentApplyPreviewRequest
