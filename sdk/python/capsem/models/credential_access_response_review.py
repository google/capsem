"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import Literal

from .environment_mutation_response import EnvironmentMutationResponse
from .model_base import Model


class CredentialAccessResponseReview(Model):
    kind: Literal["review"]
    request: EnvironmentMutationResponse
