"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict

from .environment_apply_target_preview import EnvironmentApplyTargetPreview
from .model_base import Model


class EnvironmentApplyPreviewResponse(Model):
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    targets: list[EnvironmentApplyTargetPreview]
