"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict

from .environment_revision_reference import EnvironmentRevisionReference
from .environment_saved_setting_change import EnvironmentSavedSettingChange
from .model_base import Model


class EnvironmentSavedDiff(Model):
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    base: EnvironmentRevisionReference
    changes: list[EnvironmentSavedSettingChange]
