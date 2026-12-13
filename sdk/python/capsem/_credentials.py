"""Explicit host credential injection; returns only opaque broker references."""
from __future__ import annotations

from . import _operations as api
from . import models
from ._transport import Transport


class Credentials:
    def __init__(self, transport: Transport) -> None:
        self._transport = transport

    async def list(self, *, request_timeout: float | None = None) -> models.CredentialInventoryResponse:
        """List registered credential binding metadata as the operator."""
        return await api.list_credentials(self._transport, request_timeout=request_timeout)

    async def list_for_vm(
        self, session_id: str, *, request_timeout: float | None = None,
    ) -> models.CredentialInventoryResponse:
        """List bindings authorized by the sandbox's live policy."""
        return await api.list_vm_credentials(self._transport, id=session_id, request_timeout=request_timeout)

    async def begin_login(
        self, session_id: str, binding: models.CredentialHttpBinding, *,
        storage: str = "file", binding_id: str | None = None, request_timeout: float | None = None,
    ) -> models.CredentialLoginStarted:
        """Authorize one explicit credential result from this running sandbox."""
        body = models.CredentialLoginRequest(binding=binding, storage=models.CredentialStorage(storage))
        if binding_id is not None:
            body.binding_id = binding_id
        return await api.begin_credential_login(self._transport, id=session_id, body=body, request_timeout=request_timeout)

    async def login_status(
        self, session_id: str, *, request_timeout: float | None = None,
    ) -> models.CredentialLoginStatus:
        """Read the running sandbox's latest credential login status."""
        return await api.get_credential_login_status(
            self._transport, id=session_id, request_timeout=request_timeout,
        )

    async def inject(
        self, binding: models.CredentialHttpBinding, value: str, *, storage: str = "file",
        binding_id: str | None = None, request_timeout: float | None = None,
    ) -> models.CredentialInjectResponse:
        """Register host material for the specified HTTPS origin and placement."""
        if not isinstance(value, str) or not value:
            raise ValueError("credential value must be a nonempty string")
        body = models.CredentialInjectRequest(binding=binding, value=value, storage=models.CredentialStorage(storage))
        if binding_id is not None:
            body.binding_id = binding_id
        return await api.inject_credential(self._transport, body=body, request_timeout=request_timeout)

    async def request_access(
        self, session_id: str, binding_id: str | None = None, *,
        binding: models.CredentialHttpBinding | None = None, request_timeout: float | None = None,
    ) -> models.CredentialAccessResponse:
        """Return an approved sandbox reference or its operator review receipt."""
        if (binding_id is None) == (binding is None):
            raise ValueError("Select a binding ID or an exact HTTPS scope")
        if binding_id is not None:
            body = models.CredentialAccessRequest(binding_id=binding_id)
        else:
            body = models.CredentialAccessRequest(binding=binding)
        return await api.request_credential_access(self._transport, id=session_id, body=body, request_timeout=request_timeout)
