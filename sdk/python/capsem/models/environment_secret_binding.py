"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict, StrictStr

from .environment_secret_sandbox import EnvironmentSecretSandbox
from .model_base import Model


class EnvironmentSecretBinding(Model):
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    binding_id: StrictStr
    env_name: StrictStr | None = None
    sandbox: EnvironmentSecretSandbox | None = None
