"""Report official agent images whose pinned agent is behind its vendor.

Compares each terminal agent's Dockerfile pin with the version the vendor's own
channel serves today. It only reports: a bump changes checksums, needs
qualification, and lands as a reviewed commit.

Usage: python -m images.ci.releases
"""

from __future__ import annotations

import json
import re
import urllib.request
from collections.abc import Callable
from pathlib import Path

IMAGES = Path(__file__).resolve().parents[1]
TIMEOUT = 30
MAX_BYTES = 4 * 1024 * 1024
VERSION = re.compile(r"\d+\.\d+\.\d+")

#: image -> (Dockerfile ARG, vendor endpoint, how to read the version from it).
#: Claude Code publishes a `stable` channel; the other two publish only latest.
AGENTS: dict[str, tuple[str, str, Callable[[str], str]]] = {
    "claude-code": (
        "CLAUDE_VERSION",
        "https://downloads.claude.ai/claude-code-releases/stable",
        str.strip,
    ),
    "codex-cli": (
        "CODEX_VERSION",
        "https://registry.npmjs.org/@openai/codex/latest",
        lambda body: json.loads(body)["version"],
    ),
    "agy": (
        "AGY_VERSION",
        "https://api.github.com/repos/google-antigravity/antigravity-cli/releases/latest",
        lambda body: json.loads(body)["tag_name"].removeprefix("v"),
    ),
}


def fetch(url: str) -> str:
    with urllib.request.urlopen(url, timeout=TIMEOUT) as response:
        return response.read(MAX_BYTES).decode()


def pinned(image: str, argument: str) -> str:
    recipe = (IMAGES / image / "Dockerfile").read_text()
    (value,) = re.findall(rf"^ARG {argument}=(\S+)$", recipe, re.MULTILINE)
    return value


def behind(read: Callable[[str], str] = fetch) -> list[str]:
    """One line per agent whose pin differs from what its vendor serves."""
    found = []
    for image, (argument, url, version) in AGENTS.items():
        current = version(read(url))
        if not VERSION.fullmatch(current):
            raise ValueError(f"{image}: {url} did not answer with a version")
        if (pin := pinned(image, argument)) != current:
            found.append(f"{image}: pinned {pin}, vendor serves {current} ({url})")
    return found


def main() -> None:
    if found := behind():
        raise SystemExit("agent images behind their vendor:\n" + "\n".join(found))
    print("every agent image pins the version its vendor serves")


if __name__ == "__main__":
    main()
