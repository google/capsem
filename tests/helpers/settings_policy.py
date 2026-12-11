"""Write policy into a test service's referenced enforcement rule pack.

Policy is the built-in defaults, the user's `$CAPSEM_HOME/settings.toml` and
the corp config. A test that needs a rule writes it here: before the VM is
created, or followed by `POST /corp/reload`, which re-materializes and reloads
every running VM's policy.
"""

from __future__ import annotations

import json
import tomllib
from pathlib import Path
from typing import Any

import tomli_w


def file_name_condition(action: str, names: list[str]) -> str:
    """Allow exact synthetic filenames using the supported condition grammar."""
    if action not in {"import", "export"} or not names:
        raise ValueError("file condition needs an import/export action and filenames")
    return " || ".join(f"file.{action}.name == {json.dumps(name)}" for name in names)


def write_settings_rule(home_dir: Path, rule_id: str, **rule: Any) -> None:
    """Set one user rule in the fixture's enforcement pack."""
    settings_path = Path(home_dir) / "settings.toml"
    settings = tomllib.loads(settings_path.read_text()) if settings_path.exists() else {}
    references = settings.setdefault("rule_files", {})
    add_reference = "enforcement" not in references
    rules_path = settings_path.parent / references.setdefault("enforcement", "test-enforcement.toml")
    pack = tomllib.loads(rules_path.read_text()) if rules_path.exists() else {}
    pack.setdefault("profiles", {}).setdefault("rules", {})[rule_id] = {"name": rule_id, **rule}
    rules_path.write_text(tomli_w.dumps(pack))
    if add_reference:
        settings_path.write_text(tomli_w.dumps(settings))


def reload_policy(client: Any) -> dict[str, Any]:
    """Put the current settings.toml in force in every running VM."""
    response = client.post("/corp/reload", {}, timeout=30)
    assert response.get("success") is True, response
    return response


def apply_settings_rule(service: Any, rule_id: str, **rule: Any) -> dict[str, Any]:
    """Write one rule into the test rule pack and reload running VMs."""
    write_settings_rule(service.home_dir, rule_id, **rule)
    return reload_policy(service.client())
