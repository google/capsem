"""Discovery binds skills and MCP tools to the selected environment or sandbox."""
from __future__ import annotations

import asyncio

import pytest
from capsem import Hypervisor, models

from .test_images import gateway

REQUEST = "00000000-0000-4000-8000-000000000001"
ENVIRONMENT = "00000000-0000-4000-8000-000000000002"


def test_selected_skill_methods_correlate_revision_and_pin():
    async def run():
        reference = models.EnvironmentRevisionReference(environment_id=ENVIRONMENT, revision_id=REQUEST)
        revision = reference.model_dump(mode="json")
        selection = {"id": "review", "version": "1.0.0", "catalog_reference": "registry.example/skills:stable",
                     "resolved_digest": "sha256:" + "0" * 64}
        metadata = {"id": "review", "version": "1.0.0", "name": "Review", "publisher": "Fixture",
                    "provenance": "Fixture catalog", "license": "Apache-2.0",
                    "compatibility": {"min_runtime_contract": 1}, "status": "active"}
        files = {"SKILL.md": "review fixture\n", "references/notes.md": "notes\n"}
        response: dict[str, object] = {"revision": revision, "discovery_fresh": False, "skills": [
            {"selection": selection, "metadata": metadata, "availability": "available"},
        ]}
        async with gateway(response=response) as (url, received), Hypervisor(url, "gateway-token") as hv:
            page = await hv.environments.skills(reference, search="fixture", limit=12)
            assert page.skills[0].selection.id == "review" and page.discovery_fresh is False
            assert 'search=fixture' in received[-1][1] and 'limit=12' in received[-1][1]
            response.clear()
            response.update(revision=revision, selection=selection, metadata=metadata, files=files, discovery_fresh=False)
            assert (await hv.environments.skill(reference, "review")).files == files
            assert f"/environments/{ENVIRONMENT}/skills/review/info?revision_id={REQUEST}" == received[-1][1]
            metadata["version"] = "2.0.0"
            with pytest.raises(ValueError, match="skill identity changed"):
                await hv.environments.skill(reference, "review")
    asyncio.run(run())


def test_vm_skill_reads_bind_sandbox_id_and_applied_revision():
    async def run():
        revision = {"environment_id": ENVIRONMENT, "revision_id": REQUEST}
        selection = {"id": "review", "version": "1.0.0", "catalog_reference": "registry.example/skills:stable",
                     "resolved_digest": "sha256:" + "0" * 64}
        metadata = {"id": "review", "version": "1.0.0", "name": "Review", "publisher": "Fixture",
                    "provenance": "Fixture catalog", "license": "Apache-2.0",
                    "compatibility": {"min_runtime_contract": 1}, "status": "active"}
        scope = {"vm_id": "vm-1", "owner_generation": REQUEST}
        detail = {"revision": revision, "selection": selection, "metadata": metadata,
                  "files": {"SKILL.md": "review fixture\n"}, "discovery_fresh": True}
        response: dict[str, object] = {**scope, "revision": revision, "skills": [], "discovery_fresh": True}
        async with gateway(response=response) as (url, received), Hypervisor(url, "gateway-token") as hv:
            vm = hv.vm(id="vm-1")
            assert (await vm.skills(revision_id=REQUEST, limit=1)).owner_generation == REQUEST
            assert received[-1][1].startswith("/vms/vm-1/skills/list?")
            response["revision"] = None
            with pytest.raises(ValueError, match="revision identity changed"):
                await vm.skills(revision_id=REQUEST)
            assert (await vm.skills()).revision is None
            response.clear()
            response.update(**scope, skill=detail)
            assert (await vm.skill("review", revision_id=REQUEST)).skill.files == detail["files"]
            assert received[-1][1] == f"/vms/vm-1/skills/review/info?revision_id={REQUEST}"
            response["vm_id"] = "vm-2"
            with pytest.raises(ValueError, match="skill identity changed"):
                await vm.skill("review")
    asyncio.run(run())


def test_vm_mcp_inventory_preserves_identity_and_input_schema():
    async def run():
        scope = {"vm_id": "vm-1", "owner_generation": REQUEST}
        schema = {"type": "object", "properties": {"query": {"type": "string"}}}
        response: dict[str, object] = {**scope, "servers": []}
        async with gateway(response=response) as (url, received), Hypervisor(url, "gateway-token") as hv:
            vm = hv.vm(id="vm-1")
            assert (await vm.mcps()).owner_generation == REQUEST
            assert received[-1][1] == "/vms/vm-1/mcps"
            response["vm_id"] = "vm-2"
            with pytest.raises(ValueError, match="inventory identity changed"):
                await vm.mcps()
            response.clear()
            response.update(**scope, server_id="library", tools=[{
                "namespaced_name": "library__search", "original_name": "search",
                "input_schema": schema, "definition_digest": "observed", "definition_pin": "not_recorded",
            }])
            assert (await vm.mcp_tools("library")).tools[0].input_schema == schema
            assert received[-1][1] == "/vms/vm-1/mcps/library/tools"
            with pytest.raises(ValueError, match="inventory identity changed"):
                await vm.mcp_tools("other")
    asyncio.run(run())
