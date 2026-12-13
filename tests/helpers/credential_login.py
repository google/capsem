"""Submit a synthetic login result using the guest application's stdin."""

import json

import msgpack
from websockets.sync.client import connect
from websockets.typing import Subprotocol


def submit_login(gateway, vm_id: str, ticket: str, value: str) -> None:
    # Piped exec keeps the result out of the command record and terminal echo.
    with connect(
        f"ws://127.0.0.1:{gateway.port}/vms/{vm_id}/stream",
        subprotocols=[Subprotocol("capsem.stream.v3")],
        additional_headers={"Authorization": f"Bearer {gateway.token}"},
        open_timeout=10,
    ) as stream:
        start = {"type": "start", "kind": "exec", "command": "capsem-credential-login"}
        stream.send(msgpack.packb({"control": start}, use_bin_type=True))
        assert msgpack.unpackb(stream.recv(timeout=20)) == {"status": {"type": "started"}}
        submission = json.dumps({"ticket": ticket, "value": value}).encode()
        stream.send(msgpack.packb({"stdin": submission}, use_bin_type=True))
        stream.send(msgpack.packb({"control": {"type": "close_stdin"}}, use_bin_type=True))
        assert msgpack.unpackb(stream.recv(timeout=20)) == {
            "status": {"type": "exit", "code": 0, "truncated": False},
        }
