"""Generated from Capsem OpenAPI. Do not edit."""

from __future__ import annotations

from typing import TypeAlias

from .credential_login_status_failed import CredentialLoginStatusFailed
from .credential_login_status_pending import CredentialLoginStatusPending
from .credential_login_status_registered import CredentialLoginStatusRegistered

CredentialLoginStatus: TypeAlias = CredentialLoginStatusPending | CredentialLoginStatusRegistered | CredentialLoginStatusFailed
