"""Profile-era workspaces and settings remain intact when refused."""

import json
import os
import subprocess

import psutil
import pytest
from helpers.constants import ASSETS_DIR, BIN_DIR, DEFAULT_CPUS, DEFAULT_RAM_MB
from helpers.gateway import TcpHttpClient
from helpers.service import ServiceInstance, exec_output_text, wait_exec_ready
from helpers.service_gateway import ServiceGateway
from helpers.stopped_workspace import VM_ID, VM_NAME, seed_stopped_workspace

from tests.ironbank.kingslanding.test_environment_startup import request, save

pytestmark = pytest.mark.integration


def test_legacy_user_rules_refuse_service_startup():
    fixture = ServiceInstance(isolated_corp_config=True)
    try:
        settings = fixture.home_dir / "settings.toml"
        legacy = (
            '[profiles.rules.example]\nname = "example"\naction = "block"\n'
            "match = 'http.host == \"example.invalid\"'\n"
        )
        settings.write_text(legacy)
        result = subprocess.run(
            [
                str(BIN_DIR / "capsem-service"), "--foreground",
                "--uds-path", str(fixture.uds_path), "--assets-dir", str(ASSETS_DIR),
                "--process-binary", str(BIN_DIR / "capsem-process"),
                "--gateway-binary", str(BIN_DIR / "capsem-gateway"),
            ],
            env={
                **os.environ, "HOME": str(fixture.home_dir),
                "CAPSEM_HOME": str(fixture.home_dir), "CAPSEM_RUN_DIR": str(fixture.tmp_dir),
                "CAPSEM_CORP_CONFIG": str(fixture.home_dir / "corp.toml"),
            },
            capture_output=True, text=True, timeout=20, check=False,
        )
        assert result.returncode != 0, result.stdout
        assert "[profiles.rules]" in result.stderr, result.stderr
        assert "Settings → Environments" in result.stderr, result.stderr
        assert settings.read_text() == legacy
    finally:
        fixture.stop()


def test_legacy_user_rules_refuse_settings_edits_and_launches():
    service = ServiceInstance(isolated_corp_config=True)
    try:
        service.start()
        client = service.client()
        environment = save(service, {"name": "legacy-rule-recovery"})
        resources = {"ram_mb": DEFAULT_RAM_MB, "cpus": DEFAULT_CPUS}
        vm = request(service, "POST", "/vms/create", {
            **resources, "name": "legacy-rule-recovery", "persistent": True,
            "environment": environment,
        })["id"]
        assert wait_exec_ready(client, vm)
        assert request(service, "POST", f"/vms/{vm}/exec", {
            "command": "printf retained > /root/legacy-rule-recovery",
        })["exit_code"] == 0
        request(service, "POST", f"/vms/{vm}/stop", {})

        settings = service.home_dir / "settings.toml"
        original = settings.read_bytes() if settings.exists() else None
        legacy = b'["profiles"."rules"]\n'
        settings.write_bytes(legacy)
        for method, path, body in (
            ("GET", "/settings/info", None),
            ("PATCH", "/settings/edit", {"app.auto_update": False}),
            ("POST", "/vms/create", {**resources, "name": "legacy-rules-global"}),
            ("POST", "/vms/create", {
                **resources, "name": "legacy-rules-environment", "environment": environment,
            }),
            ("POST", "/run", {**resources, "command": "true", "environment": environment}),
            ("POST", f"/vms/{vm}/start", {}),
            ("POST", f"/vms/{vm}/resume", {}),
        ):
            status, response = client.call_json(method, path, body, timeout=45)
            assert status >= 400, (method, path, status, response)
            assert "[profiles.rules]" in response["error"], (method, path, response)
            assert "Settings → Environments" in response["error"], (method, path, response)
            assert settings.read_bytes() == legacy
        assert service.proc is not None
        assert all(child.name() != "capsem-process" for child in psutil.Process(service.proc.pid).children())

        if original is None:
            settings.unlink()
        else:
            settings.write_bytes(original)
        request(service, "POST", f"/vms/{vm}/start", {})
        assert wait_exec_ready(client, vm)
        recovered = request(service, "POST", f"/vms/{vm}/exec", {
            "command": "cat /root/legacy-rule-recovery",
        })
        assert recovered["exit_code"] == 0 and exec_output_text(recovered) == "retained"
    finally:
        service.stop()


def test_profile_era_vm_refuses_start_and_resume_without_spawning():
    service = ServiceInstance(isolated_corp_config=True)
    gateway = ServiceGateway(service)
    api = None
    try:
        seed_stopped_workspace(service.tmp_dir, ASSETS_DIR)
        registry = service.tmp_dir / "persistent_registry.json"
        before = json.loads(registry.read_text())
        entry = before["vms"][VM_NAME]
        entry.update(profile_id="code", base_version="0.6.6")
        registry.write_text(json.dumps(before))

        service.start()
        gateway.start()
        api = TcpHttpClient(gateway.base_url, gateway.token)
        diagnostic = "created from the 'code' profile, and profiles no longer exist"
        for operation in ("start", "resume"):
            rows = api.get("/vms/list")["sandboxes"]
            row = next(row for row in rows if row["id"] == VM_ID)
            assert row["status"] == "Incompatible", row
            assert row["can_resume"] is False, row
            assert diagnostic in row["resume_blocked_reason"], row

            code, body = api.call_json("POST", f"/vms/{VM_ID}/{operation}", {})
            assert code >= 400 and diagnostic in body["error"], (code, body)
            assert service.proc is not None
            children = psutil.Process(service.proc.pid).children()
            assert all(child.name() != "capsem-process" for child in children)
            on_disk = json.loads(registry.read_text())["vms"][VM_NAME]
            assert on_disk["profile_id"] == "code"
            assert on_disk["session_dir"] == entry["session_dir"]
    finally:
        if api is not None:
            api.close()
        gateway.stop()
        service.stop()
