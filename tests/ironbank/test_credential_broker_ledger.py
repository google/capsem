"""Native storage and egress checks for explicitly registered HTTP credentials."""

from __future__ import annotations

import json
import re
import shlex
import stat
import uuid
from contextlib import closing, suppress

import psutil
import pytest
from helpers.gateway import TcpHttpClient
from helpers.mock_server import start_mock_server, stop_process
from helpers.service import (
    ServiceInstance,
    exec_output_text,
    vm_name,
    vm_session_dir,
    wait_exec_ready,
)
from helpers.service_gateway import ServiceGateway
from log_streams import read_log_stream

from tests.ironbank.test_http_protocol_ledger import (
    EXPECTED_NET_COLUMNS,
    EXPECTED_SECURITY_COLUMNS,
    EXPECTED_SUBSTITUTION_COLUMNS,
    _connect_session_db,
    _table_columns,
)

pytestmark = pytest.mark.integration
ORIGIN = "https://egress.capsem.test"
BINDING = {"origin": ORIGIN, "placement": {"kind": "header", "name": "authorization"}}
MATERIAL = {"memory": "capsem_test_host_memory_only", "file": "capsem_test_host_file"}
UNSELECTED = "capsem_test_host_not_selected"
MARKERS = (*MATERIAL.values(), UNSELECTED)


@pytest.mark.parametrize("source", ("api", "startup"))
def test_explicit_credentials_stay_host_side_on_a_plaintext_upstream(monkeypatch, source: str) -> None:
    service = ServiceInstance()
    gateway = ServiceGateway(service)
    upstream = None
    vm_id = None
    client = None
    try:
        transcript = service.tmp_dir / "upstream.jsonl"
        upstream, ready = start_mock_server(request_log=transcript)
        corp = service.tmp_dir / "corp.toml"
        corp.write_text(f'''
refresh_policy = "24h"
[network.dns]
upstreams = [{json.dumps(ready["dns_udp_addr"])}]
[network.upstream_overrides."egress.capsem.test:443"]
dial = {json.dumps(ready["http_addr"])}
protocol = "http"
[settings."vm.resources.log_bodies"]
value = true
modified = "2026-06-14T00:00:00Z"
[corp.rules.allow_ironbank_host_injection]
name = "allow_ironbank_host_injection"
action = "allow"
priority = -100
detection_level = "informational"
reason = "Test that credential binding checks also cover allowed requests."
match = 'http.host == "egress.capsem.test" && tcp.port == "443" && http.path == "/echo"'
''')
        monkeypatch.setenv("CAPSEM_CORP_CONFIG", str(corp))
        inputs = {
            storage: {"binding": BINDING, "value": value, "storage": storage}
            for storage, value in MATERIAL.items()
        }
        if source == "startup":
            path = service.home_dir / "host-input.json"
            path.write_text(json.dumps({"credentials": list(inputs.values())}))
            path.chmod(0o600)
            monkeypatch.setenv("CAPSEM_CREDENTIAL_INJECTION_FILE", str(path))
            monkeypatch.setenv("CAPSEM_CREDENTIAL_INJECTION_ENV", "GOOGLE_API_KEY")
            monkeypatch.setenv("GOOGLE_API_KEY", UNSELECTED)

        service.start()
        gateway.start()
        client = TcpHttpClient(gateway.base_url, gateway.token)
        status, denied = client.call_json("POST", "/credentials/inject", inputs["memory"], use_auth=False)
        assert status == 401 and "credential_ref" not in denied
        registrations = {}
        if source == "api":
            for storage, payload in inputs.items():
                response = client.post("/credentials/inject", payload)
                assert set(response) == {"binding_id", "credential_ref", "storage"}
                assert response["storage"] == storage
                registrations[storage] = response

        store = service.home_dir / "credential-store.http.json"
        assert stat.S_IMODE(store.stat().st_mode) == 0o600
        persisted = store.read_text()
        records = json.loads(persisted)
        assert len(records) == 1 and MATERIAL["file"] in persisted
        assert MATERIAL["memory"] not in persisted and UNSELECTED not in persisted
        binding_id, record = next(iter(records.items()))
        if source == "startup":
            registrations["file"] = {"binding_id": binding_id, "credential_ref": record["reference"]}
        assert registrations["file"]["binding_id"] == binding_id

        for registration in registrations.values():
            assert re.fullmatch(r"credential:http:[0-9a-f]{64}", registration["credential_ref"])
            assert all(value not in repr(registration) for value in MARKERS)
        saved = client.post("/environments/create", {
            "request_id": str(uuid.uuid4()),
            "specification": {
                "name": "ironbank-credential-origin",
                "secrets": {name: {"binding_id": reg["binding_id"]} for name, reg in registrations.items()},
            },
            "reason": "Grant the fixture credentials to the test VM.",
        })
        assert saved["application"] == "applied"
        vm_id = client.post("/vms/create", {"name": vm_name("host-injection"), "environment": saved["result"]})["id"]
        assert wait_exec_ready(client, vm_id)
        assert service.proc is not None
        owners = [child for child in psutil.Process(service.proc.pid).children() if child.name() == "capsem-process"]
        assert len(owners) == 1
        assert all(value not in repr(owners[0].environ()) for value in MARKERS)

        refs = [registration["credential_ref"] for registration in registrations.values()]
        script = f'''import json, urllib.error, urllib.request
statuses = []
for reference in [None, *{refs!r}]:
    headers = {{"Authorization": "Bearer " + reference}} if reference else {{}}
    request = urllib.request.Request({(ORIGIN + "/echo")!r}, data=b"fixture", headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=20) as response:
            statuses.append(response.status)
    except urllib.error.HTTPError as error:
        statuses.append(error.code)
print(json.dumps(statuses))
'''
        result = client.post(f"/vms/{vm_id}/exec", {
            "target": "vm", "command": "python3 -c " + shlex.quote(script), "timeout_secs": 75,
        }, timeout=85)
        assert result["exit_code"] == 0, result
        assert json.loads(exec_output_text(result)) == [200] + [502] * len(refs)
        requests = [json.loads(line) for line in transcript.read_text().splitlines()]
        echo = [row for row in requests if row.get("path") == "/echo"]
        assert len(echo) == 1 and "authorization" not in echo[0]["headers"]

        session = vm_session_dir(service.tmp_dir, client, vm_id)
        with closing(_connect_session_db(service, vm_id)) as ledger:
            for table, columns in (
                ("net_events", EXPECTED_NET_COLUMNS),
                ("security_rule_events", EXPECTED_SECURITY_COLUMNS),
                ("substitution_events", EXPECTED_SUBSTITUTION_COLUMNS),
            ):
                assert _table_columns(ledger, table) == columns
                assert all(value not in repr([tuple(row) for row in ledger.execute(f"SELECT * FROM {table}")])
                           for value in MARKERS)
            assert ledger.execute("SELECT * FROM substitution_events WHERE outcome='injected'").fetchall() == []
        for name in ("process.log", "owner/logs/serial.log"):
            assert all(value not in read_log_stream(session / name) for value in MARKERS)
        service_log = service.stop_and_read_log()
        gateway_log = gateway.stop_and_read_log()
        assert all(value not in service_log + gateway_log for value in MARKERS)
    finally:
        if client is not None and vm_id is not None and service.proc is not None:
            with suppress(Exception):
                client.delete(f"/vms/{vm_id}/delete", timeout=60)
        gateway.stop()
        service.stop()
        stop_process(upstream)
