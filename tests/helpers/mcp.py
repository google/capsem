"""Shared helpers for capsem-mcp integration tests.

Centralises parse_content, content_text, and readiness-polling functions
that were previously duplicated across every MCP test module.
"""

import json
import subprocess

from .constants import EXEC_READY_TIMEOUT


def kill_mcp_proc(proc: subprocess.Popen, timeout: int = 5) -> None:
    """Terminate a capsem-mcp subprocess and close its stdio pipe fds.

    The MCP server is spawned with stdin=PIPE, stdout=PIPE so the test
    can speak JSON-RPC to it. Popen does not close those pipes when the
    process exits -- the caller must. Under
    `filterwarnings = ["error"]` in pyproject.toml, leaving them open
    surfaces as a PytestUnraisableExceptionWarning on every test using
    the fixture and turns the whole directory red.
    """
    proc.terminate()
    try:
        proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()
    for pipe in (proc.stdin, proc.stdout, proc.stderr):
        if pipe is not None and not pipe.closed:
            pipe.close()


def parse_content(result):
    """Extract and JSON-parse the first content text from a tool result."""
    return json.loads(result["content"][0]["text"])


def content_text(result):
    """Extract the raw text from the first content block."""
    return result["content"][0]["text"]


def wait_exec_ready(session, vm_name, timeout=EXEC_READY_TIMEOUT):
    """Wait until a VM responds to exec via MCP.

    The server polls internally for VM readiness, so a single call with
    adequate timeout is sufficient.
    """
    try:
        res = session.call_tool("capsem_vm_exec", {
            "id": vm_name,
            "command": "echo ready",
            "timeout_secs": timeout,
        })
        return "ready" in content_text(res)
    except (AssertionError, KeyError):
        return False


def wait_file_ready(session, vm_name, timeout=EXEC_READY_TIMEOUT):
    """Wait until a VM responds to write_file+read_file roundtrip.

    The server polls internally for VM readiness, so a single call with
    adequate timeout is sufficient.
    """
    probe_path = "/root/.capsem-ready-probe"
    try:
        session.call_tool("capsem_file_write", {
            "id": vm_name, "path": probe_path, "content": "ready",
        })
        res = session.call_tool("capsem_file_read", {
            "id": vm_name, "path": probe_path,
        })
        data = parse_content(res)
        return data.get("content") == "ready"
    except (AssertionError, KeyError, json.JSONDecodeError):
        return False
