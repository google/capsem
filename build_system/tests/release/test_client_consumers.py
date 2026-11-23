"""Public consumer configuration cannot borrow publisher or workspace settings."""

import json
import sys
import tomllib
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from importlib import metadata
from pathlib import Path
from types import ModuleType, SimpleNamespace

import pytest
from capsem_builder.gate.config import load
from capsem_builder.gate.versions import workspace_version
from capsem_builder.release.tools import client_consumers
from capsem_builder.release.tools.client_consumer_probes import PYTHON
from capsem_builder.release.tools.client_consumers import clean_environment


def test_consumers_discard_authentication_and_local_dependency_overrides() -> None:
    denied = {
        "PYPI_TOKEN", "NPM_TOKEN", "NODE_AUTH_TOKEN", "CARGO_REGISTRY_TOKEN", "UV_PUBLISH_TOKEN",
        "UV_INDEX", "UV_INDEX_URL", "UV_OFFLINE", "PIP_INDEX_URL", "GITHUB_TOKEN", "GH_TOKEN",
        "NPM_CONFIG_REGISTRY", "npm_config_userconfig", "CARGO_REGISTRIES_CRATES_IO_INDEX",
        "PYTHONPATH", "PYTHONHOME", "NODE_PATH", "NODE_OPTIONS", "VIRTUAL_ENV",
        "CAPSEM_GATEWAY_URL", "CAPSEM_GATEWAY_TOKEN", "CAPSEM_GATEWAY_TOKEN_FILE", "CAPSEM_AGENT_CAPABILITY",
        "ACTIONS_ID_TOKEN_REQUEST_URL", "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
    }
    source = dict.fromkeys(denied, "must-not-reach-consumer")
    source.update(PATH="/bin", CAPSEM_RUN_DIR="/private/fixture/run")
    assert clean_environment(source) == {"PATH": "/bin", "CAPSEM_RUN_DIR": "/private/fixture/run"}
    assert denied <= source.keys(), "cleaning must not mutate publisher environment"


def test_python_probe_loads_the_named_inspect_entry_point(monkeypatch: pytest.MonkeyPatch) -> None:
    versions = {"capsem": "0.7.3", "inspect-capsem-sandbox": "0.1.1"}
    entry_points = metadata.EntryPoints((metadata.EntryPoint("capsem", "capsem:Hypervisor", "inspect_ai"),))

    async def info() -> SimpleNamespace:
        return SimpleNamespace(gateway_version=versions["capsem"])

    @asynccontextmanager
    async def hypervisor() -> AsyncIterator[SimpleNamespace]:
        yield SimpleNamespace(info=info)

    sdk = ModuleType("capsem")
    sdk.__file__ = str(Path(sys.prefix) / "capsem.py")
    sdk.__dict__["Hypervisor"] = hypervisor
    monkeypatch.setitem(sys.modules, "capsem", sdk)
    monkeypatch.setattr(metadata, "entry_points", entry_points.select)
    monkeypatch.setattr(metadata, "version", versions.__getitem__)
    monkeypatch.setenv("CLIENT_VERSION", versions["capsem"])
    monkeypatch.setenv("INSPECT_VERSION", versions["inspect-capsem-sandbox"])
    exec(compile(PYTHON, "<registry-probe>", "exec"), {})


def test_public_consumers_install_only_the_enabled_registries(monkeypatch: pytest.MonkeyPatch) -> None:
    config = load(Path(__file__).resolve().parents[3])
    version = workspace_version(config.root)
    inspect_version = tomllib.loads(
        config.path(config.integrations_inspect_ai.manifest).read_text()
    )["project"]["version"]
    commands = []

    def run(argv, *, cwd, env, **_kwargs):
        commands.append(argv)
        assert argv[0] != "cargo", "Cargo registry publication and consumption are deferred"
        assert "ACTIONS_ID_TOKEN_REQUEST_TOKEN" not in env
        if argv[:2] == ["npm", "install"]:
            packages = {f"node_modules/@capsem/{name}": {
                "version": version, "resolved": f"https://registry.npmjs.org/@capsem/{name}/fixture.tgz",
            } for name in ("sdk", "mcp")}
            (cwd / "package-lock.json").write_text(json.dumps({"packages": packages}))
        if argv == ["node", "probe.mjs"]:
            probe = (cwd / "probe.mjs").read_text()
            assert "--token-file" not in probe
            assert "'--access-id', access.id" in probe
            assert "CAPSEM_AGENT_CAPABILITY: capability" in probe
            assert "[AgentOperation.INSPECT], environment_ids: [visible.environment_id], sessions: []" in probe
            assert "revokeAgentAccess(operator, {id: access.id})" in probe

    monkeypatch.setattr(client_consumers.subprocess, "run", run)
    client_consumers.verify(config, {"PATH": "/bin", "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "publisher-only"})
    python_installs = [argv for argv in commands if argv[:3] == ["uv", "pip", "install"]]
    assert len(python_installs) == 1
    assert f"capsem=={version}" in python_installs[0]
    assert f"inspect-capsem-sandbox=={inspect_version}" in python_installs[0]
    assert 'metadata.entry_points(group="inspect_ai", name="capsem")' in PYTHON
    assert 'metadata.version("inspect-capsem-sandbox") == os.environ["INSPECT_VERSION"]' in PYTHON
    assert any(argv[:2] == ["npm", "install"] for argv in commands)
    assert ["node", "probe.mjs"] in commands
