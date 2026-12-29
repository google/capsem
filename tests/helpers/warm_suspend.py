"""Which platforms save a running machine: the tests' copy of `warm_suspend_available`."""

from __future__ import annotations

import platform
import sys

import pytest

#: Linux on x86_64. macOS waits for #378; KVM on arm64 has no checkpoint.
AVAILABLE = sys.platform == "linux" and platform.machine() == "x86_64"

needs_warm_suspend = pytest.mark.skipif(
    not AVAILABLE, reason="this platform does not offer warm suspend (#378)",
)
