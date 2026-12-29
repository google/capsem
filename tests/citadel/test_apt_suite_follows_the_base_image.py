"""No script may name an Ubuntu suite; it reads the base image's own.

A spelled suite installs that release's packages onto whichever base it is
given. The release base was once moved to Ubuntu 22.04 and changed nothing: the
image said 22.04 while its C library came from 24.04, and every published
program still refused to start on 22.04. The Dockerfile and the package list
were both right, so only a rule about the scripts catches it.
"""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = sorted((ROOT / "build_system").rglob("*.sh"))
SUITES = re.compile(r"^\s*Suites:\s*(.*)$", re.MULTILINE)


def test_every_ubuntu_source_uses_the_suite_of_its_base_image() -> None:
    writers = {
        path.relative_to(ROOT).as_posix(): path.read_text(encoding="utf-8")
        for path in SCRIPTS
        if SUITES.search(path.read_text(encoding="utf-8"))
    }

    assert len(writers) >= 3, sorted(writers)
    for name, text in writers.items():
        for suites in SUITES.findall(text):
            spelled = [suite for suite in suites.split() if not suite.startswith("$suite")]
            assert not spelled, f"{name} names {spelled} instead of reading the base image's suite"
        assert 'suite="${UBUNTU_CODENAME:?' in text, name
        assert ". /etc/os-release" in text, name
