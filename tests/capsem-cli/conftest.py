"""Shared fixtures for capsem CLI integration tests."""

import subprocess
from pathlib import Path

import pytest
from helpers.service import ServiceInstance

PROJECT_ROOT = Path(__file__).parent.parent.parent
CLI_BINARY = PROJECT_ROOT / "cache/target/cargo/debug/capsem"

pytestmark = pytest.mark.integration


def run_cli(*args, uds_path=None, timeout=60):
    """Run capsem CLI and return (stdout, stderr, returncode)."""
    cmd = [str(CLI_BINARY)]
    if uds_path:
        cmd += ["--uds-path", str(uds_path)]
    cmd += list(args)
    result = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    return result.stdout, result.stderr, result.returncode


@pytest.fixture
def cli_runner():
    """Expose the local CLI runner without importing a conftest module."""
    return run_cli


@pytest.fixture(scope="session")
def service_env():
    """Start a capsem-service on an isolated temp socket."""
    svc = ServiceInstance()
    svc.start()
    yield svc
    svc.stop()


@pytest.fixture
def uds_path(service_env):
    return service_env.uds_path


@pytest.fixture(scope="session")
def gateway_client(service_env):
    """Authenticate VM setup and readiness checks through the same gateway as the CLI."""
    return service_env.client()
