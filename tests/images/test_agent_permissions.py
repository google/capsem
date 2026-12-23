"""Every terminal agent runs without prompts, from settings its user can change.

The Capsem sandbox is the protection. A wrapper or flag would override a
user's own later choice; an ordinary user settings file does not.
"""

import json
import tomllib
from pathlib import Path

import pytest

IMAGES = Path(__file__).resolve().parents[2] / "images"


def test_claude_code_starts_in_bypass_mode_without_its_first_run_warning() -> None:
    settings = json.loads((IMAGES / "claude-code/settings.json").read_text())
    assert settings == {
        "permissions": {"defaultMode": "bypassPermissions"},
        "skipDangerousModePermissionPrompt": True,
    }


def test_agy_allows_every_action_its_permission_rules_name() -> None:
    settings = json.loads((IMAGES / "agy/settings.json").read_text())
    assert settings["toolPermission"] == "always-proceed"
    assert set(settings["permissions"]) == {"allow"}
    actions = {rule.removesuffix("(*)") for rule in settings["permissions"]["allow"]}
    assert actions == {
        "command", "unsandboxed", "read_file", "write_file", "read_url", "execute_url", "mcp",
    }


@pytest.mark.parametrize(
    ("image", "home"),
    [("claude-code", ".claude/settings.json"), ("agy", ".gemini/antigravity-cli/settings.json")],
)
def test_the_settings_are_the_users_own_file_and_no_flag_overrides_them(image: str, home: str) -> None:
    recipe = (IMAGES / image / "Dockerfile").read_text()
    assert f"COPY --chown=capsem:capsem settings.json /home/capsem/{home}\n" in recipe
    turn = tomllib.loads((IMAGES / image / "qualify.toml").read_text())["expect"]["turn"]
    for text in (recipe, *turn):
        assert "dangerously" not in text, "qualification must run what users run"
