"""Shared fixtures for build chain E2E tests.

Validates cargo build -> codesign -> pack-initrd -> manifest -> boot.
"""

import os
import subprocess
from pathlib import Path

import pytest
from capsem_builder.gate.config import for_root
from helpers.bounded import bounded

PROJECT_ROOT = Path(__file__).parent.parent.parent
ASSETS_DIR = PROJECT_ROOT / "cache" / "target" / "assets"
TARGET_DIR = PROJECT_ROOT / "cache" / "target" / "cargo" / "debug"
ENTITLEMENTS = PROJECT_ROOT / "build_system/packaging/macos/entitlements.plist"

IS_MACOS = os.uname().sysname == "Darwin"

DAEMON_CRATES = ["capsem-service", "capsem-process", "capsem", "capsem-app"]
DAEMON_BINARIES = {
    "capsem-service": TARGET_DIR / "capsem-service",
    "capsem-process": TARGET_DIR / "capsem-process",
    "capsem": TARGET_DIR / "capsem",
    "capsem-app": TARGET_DIR / "capsem-app",
}

pytestmark = pytest.mark.build_chain


def host_arch():
    return "arm64" if os.uname().machine == "arm64" else "x86_64"


@pytest.fixture(scope="session")
def built_binaries():
    """Build all daemon crates once for the session."""
    timeout = for_root(PROJECT_ROOT).signing.build_timeout_seconds
    result = subprocess.run(
        bounded(["cargo", "build"] + [arg for c in DAEMON_CRATES for arg in ["-p", c]], timeout),
        cwd=PROJECT_ROOT,
        capture_output=True,
        text=True,
    )
    assert result.returncode == 0, f"cargo build failed:\n{result.stderr}"
    return DAEMON_BINARIES


@pytest.fixture(scope="session")
def signed_binaries(built_binaries):
    """Sign all daemon binaries (macOS only)."""
    if not IS_MACOS:
        return built_binaries

    for name, path in built_binaries.items():
        if not path.exists():
            continue
        result = subprocess.run(
            [
                "codesign", "--sign", "-",
                "--entitlements", str(ENTITLEMENTS),
                "--force",
                str(path),
            ],
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, f"Failed to sign {name}: {result.stderr}"
    return built_binaries
