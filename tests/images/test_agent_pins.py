"""Each third-party version has one owner; its repeats must agree with it.

The official recipes own the pins. capsem-debug builds from its own context,
so it has to repeat them, and a bump that misses the repeat would test one
version and ship another.
"""

import json
import re
from pathlib import Path

import pytest

IMAGES = Path(__file__).resolve().parents[2] / "images"
DEBUG_TOOLS = "capsem-debug/install-tools.sh"
SHA256 = re.compile(r"\b[0-9a-f]{64}\b")


def _pin(path: str, name: str) -> str:
    """The one `NAME=value` an ARG or a shell assignment gives in `path`."""
    (value,) = re.findall(rf"^(?:ARG )?{name}=(\S+)$", (IMAGES / path).read_text(), re.MULTILINE)
    return value


@pytest.mark.parametrize(
    ("owner", "repeat", "names"),
    [
        ("base/Dockerfile", "capsem-debug/Dockerfile", ["DEBIAN_SNAPSHOT"]),
        ("base/install-tools.sh", DEBUG_TOOLS, ["NODE_VERSION", "UV_VERSION", "OLLAMA_VERSION"]),
        ("claude-code/Dockerfile", DEBUG_TOOLS, ["CLAUDE_VERSION"]),
        ("agy/Dockerfile", DEBUG_TOOLS, ["AGY_VERSION"]),
    ],
)
def test_the_debug_image_repeats_the_official_pins(owner: str, repeat: str, names: list[str]) -> None:
    for name in names:
        assert _pin(repeat, name) == _pin(owner, name), f"{repeat} {name} differs from {owner}"
    checksums = set(SHA256.findall((IMAGES / owner).read_text()))
    missing = checksums - set(SHA256.findall((IMAGES / repeat).read_text()))
    assert not missing, f"{repeat} lacks checksums {owner} pins: {sorted(missing)}"


def test_the_debug_image_locks_the_official_codex() -> None:
    version = _pin("codex-cli/Dockerfile", "CODEX_VERSION")
    manifest = json.loads((IMAGES / "capsem-debug/package.json").read_text())
    lock = json.loads((IMAGES / "capsem-debug/package-lock.json").read_text())
    assert manifest["dependencies"]["@openai/codex"] == version
    assert lock["packages"]["node_modules/@openai/codex"]["version"] == version
