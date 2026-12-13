"""Credential injection is one authenticated request and returns no material."""
import asyncio

import pytest
from capsem import HttpError, Hypervisor
from capsem.models import CredentialHttpBinding, HttpCredentialPlacementHeader

from .test_images import gateway

ORIGIN = "https://tickets.example"
BINDING = CredentialHttpBinding(
    origin=ORIGIN, placement=HttpCredentialPlacementHeader(kind="header", name="authorization"),
)
BINDING_ID = "00000000-0000-4000-8000-000000000002"

def test_credential_inventory_exposes_binding_metadata_at_the_requested_scope():
    async def run():
        session_id = "00000000-0000-4000-8000-000000000001"
        inventory = {"bindings": [{"binding_id": BINDING_ID, "binding": BINDING.model_dump()}]}
        async with gateway(response=inventory) as (url, received), Hypervisor(url, "gateway-token") as hv:
            assert (await hv.credentials.list()).model_dump() == inventory
            assert (await hv.credentials.list_for_vm(session_id)).model_dump() == inventory
            assert received == [("GET", "/credentials", None), ("GET", f"/vms/{session_id}/credentials", None)]
    asyncio.run(run())


def test_injection_file_and_memory_preserve_exact_host_request_and_reference():
    async def run():
        reference = "credential:http:" + "a" * 64
        for storage in ["file", "memory"]:
            registered = {"credential_ref": reference, "storage": storage, "binding_id": BINDING_ID}
            async with gateway(response=registered) as (url, received):
                async with Hypervisor(url, "gateway-token") as hv:
                    response = await hv.credentials.inject(BINDING, "private-test-key", storage=storage)
                    assert response.credential_ref == reference
                    assert response.binding_id == BINDING_ID
                    assert response.storage == storage
                    assert "private-test-key" not in repr(response)
                assert received == [("POST", "/credentials/inject", {
                    "binding": BINDING.model_dump(), "value": "private-test-key", "storage": storage,
                })]
    asyncio.run(run())


def test_injection_refusal_is_not_replayed():
    async def run():
        async with gateway(response={"error": "credential handoff unavailable"}, status=503) as (url, received), Hypervisor(url, "gateway-token") as hv:
            with pytest.raises(HttpError):
                await hv.credentials.inject(BINDING, "private-test-key", storage="memory")
            assert len(received) == 1
    asyncio.run(run())


def test_scoped_credential_request():
    async def run():
        session_id = "00000000-0000-4000-8000-000000000001"
        reference = "credential:http:" + "a" * 64
        granted = {"kind": "granted", "binding": BINDING.model_dump(), "credential_ref": reference}
        async with gateway(response=granted) as (url, received), Hypervisor(url, "gateway-token") as hv:
            access = await hv.credentials.request_access(session_id, BINDING_ID)
            assert access.kind == "granted"
            assert access.credential_ref == reference
            assert received == [("POST", f"/vms/{session_id}/credentials/request", {"binding_id": BINDING_ID})]

    asyncio.run(run())


def test_origin_based_request_returns_a_review_and_operator_can_fill_its_binding():
    async def run():
        session_id = "00000000-0000-4000-8000-000000000001"
        registered = {"binding_id": BINDING_ID, "credential_ref": "credential:http:" + "a" * 64, "storage": "file"}
        async with gateway(response=registered) as (url, received), Hypervisor(url, "gateway-token") as hv:
            saved = await hv.credentials.inject(BINDING, "private-test-key", binding_id=BINDING_ID)
            assert saved.binding_id == BINDING_ID
            assert received == [("POST", "/credentials/inject", {
                "binding": BINDING.model_dump(), "binding_id": BINDING_ID, "storage": "file",
                "value": "private-test-key",
            })]
        receipt = {
            "kind": "review", "request": {
                "request_id": session_id, "environment_id": session_id, "decision": "pending",
                "application": "pending", "observed_revision": "0123456789ab", "result": None,
            },
        }
        async with gateway(response=receipt) as (url, received), Hypervisor(url, "gateway-token") as hv:
            review = await hv.credentials.request_access(session_id, binding=BINDING)
            assert review.kind == "review"
            assert review.request.request_id == session_id
            assert received == [("POST", f"/vms/{session_id}/credentials/request", {"binding": BINDING.model_dump()})]

    asyncio.run(run())


def test_credential_login_authorizes_the_exact_scope_and_reads_its_status():
    async def run():
        session_id = "00000000-0000-4000-8000-000000000001"
        login_id = "00000000-0000-4000-8000-000000000003"
        route = f"/vms/{session_id}/credentials/login"
        started = {"login_id": login_id, "ticket": "a" * 64, "expires_in_seconds": 300}
        async with gateway(response=started) as (url, received), Hypervisor(url, "gateway-token") as hv:
            assert (await hv.credentials.begin_login(session_id, BINDING, storage="memory")).login_id == login_id
            assert received == [("POST", route, {"binding": BINDING.model_dump(), "storage": "memory"})]
        async with gateway(response={"kind": "pending", "login_id": login_id}) as (url, received), Hypervisor(url, "gateway-token") as hv:
            assert (await hv.credentials.login_status(session_id)).kind == "pending"
            assert received == [("GET", route, None)]
    asyncio.run(run())
