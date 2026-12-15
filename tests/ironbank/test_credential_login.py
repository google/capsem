"""A workload can hand off an explicit login result through its VM owner."""

import json
import re
from contextlib import closing, suppress
from uuid import uuid4

import pytest
from helpers.credential_login import submit_login
from helpers.gateway import TcpHttpClient
from helpers.image_session import image_session
from helpers.service import ServiceInstance, vm_name, wait_exec_ready
from helpers.service_gateway import ServiceGateway
from log_streams import read_log_stream

from tests.ironbank.kingslanding.test_environment_approval import delegate
from tests.ironbank.test_http_protocol_ledger import _eventually

pytestmark = pytest.mark.integration


def test_workload_login_registers_a_scoped_host_credential():
    service = ServiceInstance()
    gateway = ServiceGateway(service)
    value = "ironbank-fake-login-result"
    try:
        service.start()
        gateway.start()
        client = TcpHttpClient(gateway.base_url, gateway.token)
        with image_session(service, service.tmp_dir / "registry", vm_name("credential-login"), client=client) as vm:
            route = f"/vms/{vm}/credentials/login"
            started = client.post(route, {
                "binding": {
                    "origin": "https://service.capsem.test",
                    "placement": {"kind": "header", "name": "authorization"},
                },
                "storage": "memory",
            })
            assert client.get(route) == {"kind": "pending", "login_id": started["login_id"]}

            submit_login(gateway, vm, started["ticket"], value)

            result = _eventually(lambda: client.get(route), lambda status: status["kind"] != "pending")
            assert result["kind"] == "registered" and result["login_id"] == started["login_id"]
            assert result["credential"]["storage"] == "memory"
            assert re.fullmatch(r"credential:http:[0-9a-f]{64}", result["credential"]["credential_ref"])
            assert value not in json.dumps(result)
            assert started["ticket"] not in json.dumps(result)

        service.stop_and_read_log()
        for log in service.tmp_dir.rglob("*.log"):
            content = read_log_stream(log)
            assert value not in content, log
            assert started["ticket"] not in content, log
        store = service.home_dir / "credential-store.http.json"
        assert not store.exists() or value not in store.read_text(), store
    finally:
        gateway.stop()
        service.stop()


def test_credential_login_completes_one_live_review():
    service = ServiceInstance()
    gateway = ServiceGateway(service)
    operator = None
    vm = None
    binding = {
        "origin": "https://login-review.capsem.test",
        "placement": {"kind": "header", "name": "authorization"},
    }
    try:
        service.start()
        gateway.start()
        operator = TcpHttpClient(gateway.base_url, gateway.token)
        saved = operator.post("/environments/create", {
            "request_id": str(uuid4()), "specification": {"name": "credential-login-review"},
            "reason": "Exercise explicit credential registration and live approval.",
        })
        vm = operator.post("/vms/create", {
            "name": vm_name("credential-login-review"), "environment": saved["result"],
        })["id"]
        assert wait_exec_ready(operator, vm)
        generation = operator.get(f"/vms/{vm}/info")["environment"]["owner_generation"]
        with closing(delegate(operator, gateway, vm, generation)) as agent:
            access_path = f"/vms/{vm}/credentials/request"
            receipt = agent.post(access_path, {"binding": binding})
            assert receipt["kind"] == "review" and receipt["request"]["decision"] == "pending"
            assert agent.post(access_path, {"binding": binding}) == receipt
            review_path = f"/requests/{receipt['request']['request_id']}"
            review = operator.get(review_path + "/info")
            scope = review["credential_registration"]
            assert scope["binding"] == binding
            login_path = f"/vms/{vm}/credentials/login"
            login = operator.post(login_path, {**scope, "storage": "memory"})
            submit_login(gateway, vm, login["ticket"], "capsem-synthetic-review-login")
            complete = _eventually(lambda: operator.get(login_path), lambda status: status["kind"] != "pending")
            assert complete["kind"] == "registered"
            assert complete["credential"]["binding_id"] == scope["binding_id"]
            assert agent.post(access_path, {"binding": binding}) == receipt

            resolved = operator.post(review_path + "/resolve", {
                "observed_revision": review["observed_revision"], "decision": "approve",
                "reason": "Approve one binding for this running VM.",
            })
            assert resolved["decision"] == "approved" and resolved["application"] == "applied", resolved
            granted = agent.post(access_path, {"binding": binding})
            assert granted == {
                "kind": "granted", "binding": binding, "credential_ref": complete["credential"]["credential_ref"],
            }
            assert agent.post(access_path, {"binding_id": scope["binding_id"]}) == granted
    finally:
        if operator is not None:
            if vm is not None:
                with suppress(Exception):
                    operator.delete(f"/vms/{vm}/delete", timeout=60)
            operator.close()
        gateway.stop()
        service.stop()
