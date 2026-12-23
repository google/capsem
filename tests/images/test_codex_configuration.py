"""The packaged Codex configuration follows Capsem's image update lifecycle."""

import tomllib
from pathlib import Path


def test_codex_uses_image_updates_and_keeps_the_capsem_mcp_server():
    config = tomllib.loads(
        (Path(__file__).resolve().parents[2] / "images/codex-cli/config.toml").read_text()
    )
    assert config["check_for_update_on_startup"] is False
    # The terminal seccomp filter refuses the namespace Codex's own sandbox
    # needs. The Capsem sandbox is the protection, so nothing prompts.
    assert config["sandbox_mode"] == "danger-full-access"
    assert config["approval_policy"] == "never"
    assert config["mcp_servers"]["capsem"]["url"] == "http://mcp.capsem.internal/mcp"
