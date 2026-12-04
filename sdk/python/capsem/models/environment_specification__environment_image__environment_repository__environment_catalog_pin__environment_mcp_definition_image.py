"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict, StrictStr

from .environment_image_update_constraint import EnvironmentImageUpdateConstraint
from .environment_image_update_policy import EnvironmentImageUpdatePolicy
from .model_base import Model


class EnvironmentSpecification_EnvironmentImage_EnvironmentRepository_EnvironmentCatalogPin_EnvironmentMcpDefinitionImage(Model):
    nonnullable_optional = frozenset(['update_policy'])
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    auto_update: EnvironmentImageUpdateConstraint | None = None
    reference: StrictStr
    resolved_digest: StrictStr
    resolved_version: StrictStr | None = None
    update_policy: EnvironmentImageUpdatePolicy | None = None
