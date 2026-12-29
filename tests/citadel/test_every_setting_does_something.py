"""Citadel guard: a setting shown to the user is read by the product.

The Citadel is where Capsem records architectural mistakes that must not be
repeated. "Maximum sessions" and "Minimum content sessions" stayed in the
settings page after the code that read them was removed: they accepted a value,
saved it, and changed nothing.
"""

from __future__ import annotations

import json
import subprocess
from collections.abc import Iterator
from pathlib import Path
from typing import Any

PROJECT_ROOT = Path(__file__).resolve().parents[2]
METADATA = PROJECT_ROOT / "config/settings/ui-metadata.generated.json"
#: What a setting can carry that makes generic code apply it: the guest
#: environment, the page itself, or (for `format`) a provider's domain list.
APPLIED_BY_METADATA = ("env_vars", "side_effect", "format")

RATIONALE = """\
These settings are offered to the user, but no Rust source reads their id.
Remove the setting, or connect it before offering it.
"""


def settings(node: dict[str, Any], prefix: str = "") -> Iterator[tuple[str, dict[str, Any]]]:
    for key, value in node.items():
        if not isinstance(value, dict) or key == "meta":
            continue
        name = f"{prefix}{key}"
        if isinstance(value.get("type"), str):
            yield name, value
        else:
            yield from settings(value, f"{name}.")


def applied_generically(setting: dict[str, Any]) -> bool:
    return setting["type"] == "file" or any(setting.get("meta", {}).get(key) for key in APPLIED_BY_METADATA)


def product_source() -> str:
    listed = subprocess.run(
        ["git", "ls-files", "crates/*.rs"], cwd=PROJECT_ROOT, capture_output=True, text=True, check=True
    ).stdout.splitlines()
    return "\n".join(
        (PROJECT_ROOT / path).read_text() for path in listed if "tests" not in path and "benches" not in path
    )


def unread(metadata: dict[str, Any], source: str) -> list[str]:
    return [
        name
        for name, setting in settings(metadata)
        if not applied_generically(setting) and f'"{name}"' not in source
    ]


def test_every_setting_offered_to_the_user_is_read() -> None:
    metadata = json.loads(METADATA.read_text())["settings"]
    dead = unread(metadata, product_source())
    assert not dead, f"{RATIONALE}\n" + "\n".join(dead)


def test_the_guard_sees_an_unread_setting() -> None:
    metadata = {"vm": {"used": {"type": "number"}, "dead": {"type": "number"}, "shell": {"type": "file"}}}
    assert unread(metadata, 'number("vm.used")') == ["vm.dead"]
