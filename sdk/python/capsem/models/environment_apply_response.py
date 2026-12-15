"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import TypeAlias

from .environment_apply_preview_response import EnvironmentApplyPreviewResponse
from .environment_mutation_response import EnvironmentMutationResponse

EnvironmentApplyResponse: TypeAlias = EnvironmentMutationResponse | EnvironmentApplyPreviewResponse
