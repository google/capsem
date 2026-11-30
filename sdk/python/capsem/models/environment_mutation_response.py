"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from pydantic import ConfigDict, StrictStr

from .environment_revision_reference import EnvironmentRevisionReference
from .environment_saved_diff import EnvironmentSavedDiff
from .model_base import Model, UuidString
from .request_application_state import RequestApplicationState
from .request_state import RequestState


class EnvironmentMutationResponse(Model):
    model_config = ConfigDict(strict=True, populate_by_name=True, extra="forbid")
    application: RequestApplicationState
    application_error: StrictStr | None = None
    decision: RequestState
    environment_id: UuidString
    observed_revision: StrictStr | None = None
    request_id: UuidString
    result: EnvironmentRevisionReference | None = None
    saved_diff: EnvironmentSavedDiff | None = None
