"""The two release lanes' plans, as their workflows build them.

A lane qualifies from a private prefix that holds tracked files only, so every
staged input is named absolutely. `STAGED` cannot be confused with the checkout.
"""

from __future__ import annotations

from pathlib import Path

from capsem_builder.gate import config as gate_config
from capsem_builder.gate.qualification import from_environment

from .gate import PROJECT_ROOT, built_command

STAGED = Path("/staged-release-workspace")


def _qualification(config, **runtime: str):
    settings = config.modules
    return from_environment(
        config,
        {
            settings.release_input_dir: str(STAGED / "cache/target/candidate-runtime-inputs"),
            settings.release_package: str(STAGED / "release-test-package/capsem.deb"),
            settings.release_bin_dir: str(STAGED / "cache/target/cargo/debug"),
            **runtime,
        },
    )


def binary_release_plan(shard: str | None = None):
    """The binary lane's configuration and plan, whole or one shard."""
    config = gate_config.load(PROJECT_ROOT)
    command = built_command(
        PROJECT_ROOT, "qualify-binaries", (("workspace_root", STAGED), ("shard", shard)), _qualification(config)
    )
    return config, command._describe()


def runtime_release_plan(*, activation_ready: str, shard: str | None = None):
    """The runtime lane's plan, paired with a binary or deferred."""
    config = gate_config.load(PROJECT_ROOT)
    return built_command(
        PROJECT_ROOT,
        "qualify-assets",
        (
            ("input_dir", STAGED / "cache/target/candidate-runtime-inputs"),
            ("workspace_root", STAGED),
            ("activation_ready", activation_ready),
            ("shard", shard),
        ),
        _qualification(config, **{config.modules.release_runtime: "1"}),
    )._describe()
