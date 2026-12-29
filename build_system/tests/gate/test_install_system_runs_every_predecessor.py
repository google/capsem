"""The upgrade proof installs the previous release first, so its system must run it.

The install image once followed the package build image. When packages moved to
Ubuntu 22.04 the proof moved with them, onto a system the published 0.8.0
refuses, and every upgrade from it stopped at apt's `libc6 (>= 2.39)`. What a
new package runs on is a separate proof, over every configured distribution.
"""

from __future__ import annotations

from pathlib import Path

import pytest
from capsem_builder.gate import config as gate_config
from capsem_builder.gate import installbuilder, installsystem
from capsem_builder.gate.errors import GateError
from helpers.gate import RecordingRunner

ROOT = Path(__file__).resolve().parents[3]
CONFIG = gate_config.load(ROOT)


def _on(version: str):
    builder = CONFIG.install.builder.model_copy(update={"system_version": version})
    return CONFIG.model_copy(
        update={"install": CONFIG.install.model_copy(update={"builder": builder})}
    )


def test_the_configured_system_runs_the_oldest_upgradable_release() -> None:
    system = installsystem.system(CONFIG)
    floor = tuple(int(part) for part in CONFIG.modules.transition.oldest_upgradable_glibc.split("."))
    assert system.libc_version() >= floor
    assert "@sha256:" in system.image()


@pytest.mark.parametrize(("version", "reason"), [
    ("22.04", "cannot run 0.8.0"),
    ("19.10", "names no configured Ubuntu release"),
])
def test_a_system_that_cannot_start_the_upgrade_is_refused(version: str, reason: str) -> None:
    with pytest.raises(GateError, match=reason):
        installsystem.system(_on(version))


def test_the_system_is_part_of_the_helper_identity() -> None:
    from capsem_builder.gate.docker import Docker

    docker = Docker(RecordingRunner(ROOT))
    parent = "sha256:" + "a" * 64
    tags = {
        installbuilder.image_tag(config, docker, parent_id=parent)
        for config in (CONFIG, _on("26.04"))
    }
    assert len(tags) == 2


def test_the_final_image_starts_from_the_system_not_the_build_image() -> None:
    dockerfile = (ROOT / CONFIG.install.builder.dockerfile).read_text(encoding="utf-8")
    bases = [line.split()[1] for line in dockerfile.splitlines() if line.startswith("FROM ")]
    assert bases == ["${BASE}", "${SYSTEM}"]
