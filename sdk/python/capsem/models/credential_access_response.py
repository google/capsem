"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import TypeAlias

from .credential_access_response_granted import CredentialAccessResponseGranted
from .credential_access_response_review import CredentialAccessResponseReview

CredentialAccessResponse: TypeAlias = CredentialAccessResponseGranted | CredentialAccessResponseReview
