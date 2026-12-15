"""Build successful, repeatable credential requests over the gateway."""

import json
import secrets
import time
import uuid
from dataclasses import dataclass

from helpers.credential_login import submit_login
from helpers.gateway import TcpHttpClient
from helpers.service import wait_exec_ready

REVOKE = "/credentials/{id}"
ROTATE = "/credentials/{id}/rotate"
INVENTORY = "/credentials"
VM_INVENTORY = "/vms/{id}/credentials"
LOGIN = "/vms/{id}/credentials/login"
REQUEST = "/vms/{id}/credentials/request"
ROUTES = {REVOKE, ROTATE, INVENTORY, VM_INVENTORY, LOGIN, REQUEST}
BINDING = {
    "origin": "https://route-benchmark.capsem.test",
    "placement": {"kind": "header", "name": "authorization"},
}


@dataclass(frozen=True)
class CredentialSample:
    path: str
    method: str
    expected: dict
    body: bytes | None = None
    authorization: str | None = None


def register(client: TcpHttpClient) -> dict:
    return client.post("/credentials/inject", {
        "binding": BINDING, "value": "synthetic-benchmark-input", "storage": "memory",
    })


def seed_credential_samples(client: TcpHttpClient, gateway, routes: set[str]) -> dict[str, CredentialSample]:
    samples = {}
    if REVOKE in routes:
        binding_id = register(client)["binding_id"]
        path = REVOKE.format(id=binding_id)
        client.delete(path)
        samples[REVOKE] = CredentialSample(path, "DELETE", {"binding_id": binding_id})
    if ROTATE in routes:
        binding_id = register(client)["binding_id"]
        path = ROTATE.format(id=binding_id)
        payload = {"value": "synthetic-benchmark-rotation"}
        expected = client.post(path, payload)
        samples[ROTATE] = CredentialSample(path, "POST", expected, json.dumps(payload).encode())
    if routes.isdisjoint({LOGIN, REQUEST, VM_INVENTORY}):
        if INVENTORY in routes:
            samples[INVENTORY] = seed_inventory(client)
        return samples

    registered = register(client)
    binding_id = registered["binding_id"]
    saved = client.post("/environments/create", {
        "request_id": str(uuid.uuid4()),
        "specification": {"name": "credential-route-benchmark", "secrets": {"fixture": {"binding_id": binding_id}}},
        "reason": "benchmark an authorized credential lookup",
    })
    if saved["application"] != "applied":
        raise RuntimeError("credential benchmark environment did not apply")
    vm_id = client.post("/vms/create", {
        "name": "credential-route-benchmark", "environment": saved["result"],
    })["id"]
    if not wait_exec_ready(client, vm_id, timeout=60):
        raise RuntimeError("credential benchmark VM did not become ready")
    # The service owns this VM and tears it down after all samples.
    if LOGIN in routes:
        path = LOGIN.format(id=vm_id)
        started = client.post(path, {"binding": BINDING, "storage": "memory"})
        submit_login(gateway, vm_id, started["ticket"], "synthetic-benchmark-login")
        expected = wait_registered(client, path, started["login_id"])
        samples[LOGIN] = CredentialSample(path, "GET", expected)
    if REQUEST in routes:
        generation = client.get(f"/vms/{vm_id}/info")["environment"]["owner_generation"]
        token = secrets.token_hex(32)
        access = client.post("/agent-access", {
            "request_id": str(uuid.uuid4()), "ownership_token": token, "lease_seconds": 3600,
            "scope": {"operations": ["propose"], "sessions": [{"session_id": vm_id, "owner_generation": generation}]},
        })["access"]["id"]
        path = REQUEST.format(id=vm_id)
        expected = {"kind": "granted", "binding": BINDING, "credential_ref": registered["credential_ref"]}
        samples[REQUEST] = CredentialSample(
            path, "POST", expected, json.dumps({"binding_id": binding_id}).encode(), f"Bearer {access}.{token}",
        )
    if VM_INVENTORY in routes:
        path = VM_INVENTORY.format(id=vm_id)
        expected = {"bindings": [{"binding_id": binding_id, "binding": BINDING}]}
        samples[VM_INVENTORY] = CredentialSample(path, "GET", expected)
    if INVENTORY in routes:
        samples[INVENTORY] = seed_inventory(client, binding_id)
    return samples


def seed_inventory(client: TcpHttpClient, binding_id: str | None = None) -> CredentialSample:
    if binding_id is None:
        binding_id = register(client)["binding_id"]
    expected = client.get(INVENTORY)
    if {"binding_id": binding_id, "binding": BINDING} not in expected["bindings"]:
        raise RuntimeError("credential benchmark inventory did not include its registered binding")
    return CredentialSample(INVENTORY, "GET", expected)


def wait_registered(client: TcpHttpClient, path: str, login_id: str) -> dict:
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        state = client.get(path)
        if state["login_id"] != login_id or state["kind"] == "failed":
            break
        if state["kind"] == "registered":
            return state
        time.sleep(0.05)
    raise RuntimeError("credential benchmark login did not register")
