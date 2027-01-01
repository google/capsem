"""A VM handle resolved through the authenticated HTTP gateway."""

from __future__ import annotations

from collections.abc import Awaitable, Sequence
from pathlib import Path
from typing import TypeVar

from pydantic import StrictStr, TypeAdapter

from . import _operations as api
from . import models
from ._client import Client
from ._connections import CredentialGrants
from ._container import Container
from ._networks import VmNetworks
from ._ports import Ports
from ._resources import Files, Stats
from ._transport import HttpError, Transport
from .errors import VmNotFoundError, _ErrorContext, _exec_with_timeout, _map_http_error
from .execution import ExecResult, command_deadline, lifecycle_deadline
from .readiness import lifecycle_readiness, prepare_start

_T = TypeVar("_T")


class VM(Client):
    def __init__(self, url: str | None = None, token: str | None = None, *,
                 name: str | None = None, id: str | None = None,
                 run_dir: str | Path | None = None, timeout: float = 30) -> None:
        super().__init__(url, token, run_dir=run_dir, timeout=timeout)
        self._select(name=name, id=id)

    def _select(self, *, name: str | None, id: str | None) -> None:
        if (name is None) == (id is None):
            raise ValueError("select a VM by exactly one nonempty name or id")
        self._name = TypeAdapter(StrictStr).validate_python(name) if name is not None else None
        self._id = TypeAdapter(StrictStr).validate_python(id) if id is not None else None
        if self._name == "" or self._id == "":
            raise ValueError("select a VM by exactly one nonempty name or id")
        self.files = Files(self)
        self.networks = VmNetworks(self)
        self.stats = Stats(self)
        self.container = Container(self)
        self._has_container: bool | None = None
        self.ports = Ports(self)
        self.credential_grants = CredentialGrants(self)

    @classmethod
    def _bind(cls, transport: Transport, *, id: str | None = None, name: str | None = None,
              container: bool | None = None) -> VM:
        """Bind a handle to `transport` by `id`, or lazily by `name` when `id` is unknown.

        A handle bound with `id=None` resolves `name` via `GET /vms/list` on its
        first operation; if the name is reused before then, resolution binds to
        whichever sandbox currently holds `name`.
        """
        vm = cls._from_transport(transport)
        vm._select(name=None if id else name, id=id)
        vm._name = name
        vm._has_container = container
        return vm

    @property
    def id(self) -> str | None:
        """Canonical ID, populated by the first request when selecting by name."""
        return self._id

    @property
    def name(self) -> str | None:
        return self._name

    async def _resolve(self, *, request_timeout: float | None = None) -> str:
        if self._id is None:
            response = await api.list_vms(self._transport, request_timeout=request_timeout)
            matches = [vm for vm in response.sandboxes if vm.name == self._name]
            if not matches:
                raise VmNotFoundError(f"expected one VM named {self._name!r}, found 0", vm_name=self._name)
            if len(matches) != 1:
                raise LookupError(f"expected one VM named {self._name!r}, found {len(matches)}")
            self._id = matches[0].id
        return self._id

    async def _call(self, vm_id: str, op: Awaitable[_T]) -> _T:
        try:
            return await op
        except HttpError as error:
            mapped = _map_http_error(error, _ErrorContext(vm_id=vm_id, vm_name=self._name))
            if mapped is not None:
                raise mapped from error
            raise

    async def _port_target(self) -> models.ExposureTarget:
        if self._has_container is None:
            try:
                await api.get_vm_container(self._transport, id=await self._resolve())
            except HttpError as error:
                if error.status != 404:
                    raise
                self._has_container = False
            else:
                self._has_container = True
        return models.ExposureTarget.CONTAINER if self._has_container else models.ExposureTarget.VM

    async def info(self) -> models.SandboxInfo:
        vm_id = await self._resolve()
        return await self._call(vm_id, api.get_vm_info(self._transport, id=vm_id))

    async def mcps(self, *, request_timeout: float | None = None) -> models.VmMcpServersResponse:
        """List the MCP servers reported by the running VM."""
        vm_id = await self._resolve(request_timeout=request_timeout)
        result = await self._call(vm_id, api.list_vm_mcps(
            self._transport, id=vm_id, request_timeout=request_timeout,
        ))
        if result.vm_id != vm_id:
            raise ValueError("sandbox MCP inventory identity changed")
        return result

    async def mcp_tools(self, server_id: str, *, search: str | None = None,
                        request_timeout: float | None = None) -> models.VmMcpToolsResponse:
        """List definitions reported by one of the running VM's MCP servers."""
        vm_id = await self._resolve(request_timeout=request_timeout)
        result = await self._call(vm_id, api.list_vm_mcp_tools(
            self._transport, id=vm_id, server_id=server_id, search=search, request_timeout=request_timeout,
        ))
        if result.vm_id != vm_id or result.server_id != server_id:
            raise ValueError("sandbox MCP inventory identity changed")
        return result

    async def refresh_mcp_server(self, server_id: str, *,
                                 request_timeout: float | None = None) -> models.VmMcpRefreshResponse:
        """Refresh discovery for one of this sandbox's applied MCP servers."""
        vm_id = await self._resolve(request_timeout=request_timeout)
        result = await self._call(vm_id, api.refresh_vm_mcp_server(
            self._transport, id=vm_id, server_id=server_id, request_timeout=request_timeout,
        ))
        if result.vm_id != vm_id or result.server_id != server_id:
            raise ValueError("sandbox MCP refresh identity changed")
        return result

    async def call_mcp_tool(self, server_id: str, tool_id: str, arguments: models.Value, *,
                            request_timeout: float | None = None) -> models.Value:
        """Call a tool by its original name using this sandbox's MCP policy."""
        vm_id = await self._resolve(request_timeout=request_timeout)
        return await self._call(vm_id, api.call_vm_mcp_tool(
            self._transport, id=vm_id, server_id=server_id, tool_id=tool_id,
            body=arguments, request_timeout=request_timeout,
        ))

    async def skills(self, *, revision_id: str | None = None, search: str | None = None,
                     after: str | None = None, limit: int | None = None,
                     request_timeout: float | None = None) -> models.VmSkillListResponse:
        """List skills from the acknowledged boot revision of the running VM."""
        vm_id = await self._resolve(request_timeout=request_timeout)
        result = await self._call(vm_id, api.list_vm_skills(
            self._transport, id=vm_id, revision_id=revision_id, search=search,
            after=after, limit=limit, request_timeout=request_timeout,
        ))
        if result.vm_id != vm_id or (revision_id is not None and
                (result.revision is None or result.revision.revision_id != revision_id)):
            raise ValueError("sandbox skill revision identity changed")
        return result

    async def skill(self, skill_id: str, *, revision_id: str | None = None,
                    request_timeout: float | None = None) -> models.VmSkillDetailResponse:
        """Read the complete pinned skill dictionary from the running VM's boot revision."""
        vm_id = await self._resolve(request_timeout=request_timeout)
        result = await self._call(vm_id, api.get_vm_skill(
            self._transport, id=vm_id, skill_id=skill_id, revision_id=revision_id,
            request_timeout=request_timeout,
        ))
        skill = result.skill
        if (result.vm_id != vm_id or (revision_id is not None and skill.revision.revision_id != revision_id)
                or skill.selection.id != skill_id or skill.metadata.id != skill_id
                or skill.selection.version != skill.metadata.version):
            raise ValueError("sandbox skill identity changed")
        return result

    async def exec(self, command: str, *, timeout_secs: int | None = None,
                   target: models.ExecTarget | None = None) -> ExecResult:
        body = models.ExecRequest.model_validate({
            "command": command, "timeout_secs": timeout_secs,
            **({"target": target} if target is not None else {}),
        })
        vm_id = await self._resolve()
        return await _exec_with_timeout(
            api.exec_vm(
                self._transport, id=vm_id,
                body=body,
                request_timeout=command_deadline(self._transport.timeout, timeout_secs),
            ),
            command=command, timeout_secs=timeout_secs, vm_id=vm_id, vm_name=self._name,
        )

    async def start(self) -> models.ProvisionResponse:
        vm_id = await self._resolve()
        body, timeout = await self._call(vm_id, prepare_start(self._transport, vm_id))
        return await self._call(
            vm_id,
            api.start_vm(
                self._transport, id=vm_id, body=body, request_timeout=timeout,
            ),
        )

    async def persist(self, name: str) -> models.PersistResponse:
        vm_id = await self._resolve()
        return await self._call(vm_id, api.persist_vm(
            self._transport, id=vm_id, body=models.PersistRequest(name=name),
        ))

    async def stop(self) -> models.StopResponse:
        vm_id = await self._resolve()
        return await self._call(vm_id, api.stop_vm(
            self._transport, id=vm_id, request_timeout=lifecycle_deadline(self._transport.timeout),
        ))

    async def pause(self) -> models.VmActionResponse:
        vm_id = await self._resolve()
        return await self._call(vm_id, api.pause_vm(
            self._transport, id=vm_id, request_timeout=lifecycle_deadline(self._transport.timeout),
        ))

    async def resume(self) -> models.ProvisionResponse:
        vm_id = await self._resolve()
        body, timeout = await self._call(vm_id, prepare_start(self._transport, vm_id))
        return await self._call(
            vm_id,
            api.resume_vm(
                self._transport, id=vm_id, body=body, request_timeout=timeout,
            ),
        )

    async def delete(self) -> models.VmActionResponse:
        vm_id = await self._resolve()
        return await self._call(vm_id, api.delete_vm(
            self._transport, id=vm_id, request_timeout=lifecycle_deadline(self._transport.timeout),
        ))

    async def fork(
        self,
        name: str,
        *,
        description: str | None = None,
        labels: dict[str, str] | None = None,
    ) -> VM:
        """Fork this VM into a new persistent VM.

        Args:
            name: Persistent name for the forked VM.
            description: Optional description for the forked VM.
            labels: Optional labels overriding the source VM's labels (`{}` clears).
        """
        body = models.ForkRequest(name=name, description=description, labels=labels)
        vm_id = await self._resolve()
        readiness = await self._call(vm_id, lifecycle_readiness(
            self._transport, vm_id, models.VmLifecycleIntent.FORK,
        ))
        body.expected = readiness.selection
        response = await self._call(vm_id, api.fork_vm(
            self._transport, id=vm_id, body=body, request_timeout=lifecycle_deadline(self._transport.timeout),
        ))
        return VM._bind(
            self._transport, id=response.id, name=response.name,
            container=None if readiness.selection.environment is not None else self._has_container,
        )

    async def log(self, *, grep: str | None = None, tail: int | None = None,
                  max_bytes: int | None = None) -> models.LogsResponse:
        vm_id = await self._resolve()
        return await self._call(
            vm_id, api.get_vm_logs(self._transport, id=vm_id, grep=grep, tail=tail, max_bytes=max_bytes),
        )

    async def history(self, *, limit: int | None = None, offset: int | None = None,
                      search: str | None = None, layer: models.HistoryLayerFilter | None = None) -> models.HistoryResponse:
        vm_id = await self._resolve()
        return await self._call(
            vm_id, api.get_vm_history(self._transport, id=vm_id, limit=limit, offset=offset, search=search, layer=layer),
        )

    async def timeline(self, *, trace_id: str | None = None, since: str | None = None,
                       limit: int | None = None, layers: Sequence[models.TimelineLayer] | None = None) -> models.TimelineResponse:
        vm_id = await self._resolve()
        return await self._call(
            vm_id,
            api.get_vm_timeline(
                self._transport, id=vm_id, trace_id=trace_id, since=since, limit=limit,
                layers=list(layers) if layers is not None else None,
            ),
        )
