"""Citadel guard: whatever the gate writes under the cache belongs to a stage.

A path outside every stage is never measured or pruned, and `capsem-cache
verify` fails on any machine that has it. Three were written that way (#363).
"""

from __future__ import annotations

import re
import tomllib
from collections.abc import Iterator
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parents[2]
CACHE_PATH = re.compile(r"cache/target/[^\s\"'`,;:)]*")

#: Stores its output where the command line does not say.
ALSO_WRITES = ("web/docs/tools/check-metrics-browser.py",)


def _strings(value: object) -> Iterator[str]:
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for item in value.values():
            yield from _strings(item)
    elif isinstance(value, list):
        for item in value:
            yield from _strings(item)


def test_every_configured_cache_path_is_inside_a_stage() -> None:
    policy = tomllib.loads((ROOT / "config/cache.toml").read_text())
    stages = [PurePosixPath(stage["path"]) for stage in policy["stages"].values()]
    texts = [
        *_strings(tomllib.loads((ROOT / "config/gate.toml").read_text())),
        *((ROOT / name).read_text() for name in ALSO_WRITES),
    ]
    named = {
        PurePosixPath(found).relative_to("cache")
        for text in texts
        for found in CACHE_PATH.findall(text)
    }
    assert len(named) > 30, "the configured cache paths moved out of this guard's sight"
    # A parent of stages holds nothing itself, so naming one is not writing there.
    stray = sorted(
        str(path)
        for path in named
        if not any(path == stage or stage in path.parents or path in stage.parents for stage in stages)
    )
    assert not stray, f"no stage in config/cache.toml owns: {stray}"
