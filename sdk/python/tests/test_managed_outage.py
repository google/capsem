"""What ends a managed session, and what must not, while its lease is valid."""
from __future__ import annotations

import asyncio

import pytest
from aiohttp import web
from capsem import HttpError, Hypervisor

from .test_managed import VM_ID, Service, gateway


class FlakyService(Service):
    """Answers the next claims with these statuses; None drops the connection."""

    def __init__(self) -> None:
        super().__init__()
        self.claim_outages: list[int | None] = []
        self.unavailable = False
        self.recovered = asyncio.Event()

    async def handle(self, request: web.Request) -> web.Response:
        if not request.path.endswith("/claim"):
            return await super().handle(request)
        if not (self.claim_outages or self.unavailable):
            self.recovered.set()
            return await super().handle(request)
        status = self.claim_outages.pop(0) if self.claim_outages else 503
        if status is None:
            assert request.transport is not None
            request.transport.close()
            return web.Response()
        return web.json_response({"code": "unavailable", "error": "restarting"}, status=status)


def test_a_short_gateway_outage_does_not_end_an_owned_session() -> None:
    async def run() -> None:
        service = FlakyService()
        service.expiry_seconds = 30.0
        service.claim_outages = [503, None, 429]
        async with gateway(service) as url, Hypervisor(url, "gateway-bearer") as hv:
            async with hv.managed() as vm:
                assert vm.id == VM_ID
                await asyncio.wait_for(service.recovered.wait(), 20)
                assert not service.close_seen.is_set()
            assert service.requests[-1][1]["outcome"] == "completed"
            assert sum(path == "/vms/create" for path, _, _ in service.requests) == 1
    asyncio.run(run())


def test_an_outage_longer_than_the_lease_still_ends_the_session() -> None:
    async def run() -> None:
        service = FlakyService()
        service.expiry_seconds = 2.5
        service.unavailable = True
        async with gateway(service) as url, Hypervisor(url, "gateway-bearer") as hv:
            with pytest.raises(RuntimeError, match="expired"):
                async with hv.managed():
                    await asyncio.wait_for(asyncio.Event().wait(), 20)
            assert service.requests[-1][1]["outcome"] == "failed"
    asyncio.run(run())


@pytest.mark.parametrize("status", [401, 403, 404, 409])
def test_a_refused_renewal_ends_the_session_at_once(status: int) -> None:
    async def run() -> None:
        service = FlakyService()
        service.expiry_seconds = 60.0
        service.claim_outages = [status]
        async with gateway(service) as url, Hypervisor(url, "gateway-bearer") as hv:
            with pytest.raises(HttpError) as failure:
                async with hv.managed():
                    await asyncio.wait_for(asyncio.Event().wait(), 20)
            assert failure.value.status == status
            assert not service.recovered.is_set()
            assert service.state == "closed"
    asyncio.run(run())


def test_a_lost_session_leaves_its_caller_usable() -> None:
    """The scope cancels its caller to stop the body, and must take that back."""
    async def run() -> None:
        service = FlakyService()
        service.claim_generation = "67652132-695e-432a-ac42-0e0fb995ddfd"

        async def refuse() -> None:
            raise LookupError("next step failed")

        async with gateway(service) as url, Hypervisor(url, "gateway-bearer") as hv:
            with pytest.raises(RuntimeError, match="ownership"):
                async with hv.managed():
                    await asyncio.wait_for(asyncio.Event().wait(), 20)
            caller = asyncio.current_task()
            assert caller is not None and caller.cancelling() == 0
            with pytest.raises(ExceptionGroup) as failure:
                async with asyncio.TaskGroup() as group:
                    group.create_task(refuse())
                    await asyncio.Event().wait()
            assert failure.group_contains(LookupError)
    asyncio.run(run())
