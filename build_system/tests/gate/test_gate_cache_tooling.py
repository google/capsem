"""Gate tool adapters use policy-owned keyed cache stages."""

from contextlib import nullcontext
from pathlib import Path

import pytest
from capsem_builder import gatelaunch
from capsem_builder.cache.config import load_policy
from capsem_builder.cache.leases import shared_use
from capsem_builder.cache.paths import CachePaths
from capsem_builder.cache.telemetry import ReuseScope
from capsem_builder.gate import cachetooling
from capsem_builder.gate import config as gate_config
from capsem_builder.gate.lifecycle import held
from helpers.gate import RecordingRunner

ROOT = Path(__file__).resolve().parents[3]
CONFIG = gate_config.load(ROOT)
CACHE_POLICY = load_policy(ROOT)


def test_environment_selects_uv_generation_and_shared_pnpm_store(monkeypatch) -> None:
    monkeypatch.setenv(CACHE_POLICY.authority_environment, str(ROOT))
    monkeypatch.setattr(cachetooling.shutil, "which", lambda _: "/usr/bin/sccache")
    observed: list[tuple[str, ReuseScope, Path | None]] = []

    def observe(
        _paths: CachePaths,
        stage_id: str,
        *,
        tool: str,
        key: str,
        scope: ReuseScope,
        observed_bytes: int | None = None,
        probe: Path | None = None,
    ) -> None:
        del tool, key, observed_bytes
        observed.append((stage_id, scope, probe))

    monkeypatch.setattr(cachetooling, "record_use", observe)

    environment = cachetooling.environment(CONFIG, key="source")

    assert environment[CONFIG.environment.uv_cache] == str(ROOT / "cache/tools/python/uv")
    assert environment[gatelaunch.RUFF_CACHE] == str(ROOT / "cache/tools/python/ruff")
    assert environment[CONFIG.environment.pnpm_store] == str(ROOT / "cache/tools/node/pnpm")
    assert Path(environment[cachetooling.PYTHONPYCACHEPREFIX]).parent == (
        ROOT / "cache/tools/python/pycache"
    )
    assert "cache_dir=" in environment[cachetooling.PYTEST_ADDOPTS]
    assert str(ROOT / "cache/tools/python/pytest") in environment[cachetooling.PYTEST_ADDOPTS]
    test_tmp = Path(environment[gatelaunch.TMPDIR])
    assert test_tmp.parent.parent == CACHE_POLICY.stages["test-temp"].path
    assert f"--basetemp={test_tmp / 'pytest'}" in environment[cachetooling.PYTEST_ADDOPTS]
    compiler = cachetooling.compiler_environment(CONFIG)
    assert compiler[CONFIG.environment.rustc_wrapper] == "sccache"
    assert compiler[CONFIG.environment.sccache_dir] == str(ROOT / "cache/tools/rust/sccache/objects")
    sccache = CACHE_POLICY.stages["rust-sccache"]
    assert compiler[CONFIG.environment.sccache_cache_size] == f"{sccache.warm_size_bytes // 1024**3}G"
    assert sccache.warm_size_bytes < sccache.max_size_bytes, (
        "a full store in use cannot be pruned; at the maximum its disk blocks fail every gate"
    )
    assert compiler[CONFIG.environment.sccache_base_dirs] == str(ROOT)
    assert compiler[CONFIG.environment.sccache_client_side] == "1"
    assert compiler[CONFIG.environment.sccache_idle_timeout] == "0"
    assert compiler[CONFIG.environment.sccache_server_uds] == str(
        ROOT / "cache/tools/rust/sccache/sccache.sock"
    )
    by_stage = {stage_id: (scope, probe) for stage_id, scope, probe in observed}
    assert [stage_id for stage_id, *_ in observed] == [
        "python-uv",
        "python-ruff",
        "python-pycache",
        "python-pytest",
        "node-pnpm",
        "rust-sccache",
    ]
    assert by_stage["python-uv"][0] is ReuseScope.SHARED
    assert by_stage["python-ruff"][0] is ReuseScope.SHARED
    assert by_stage["python-pycache"][0] is ReuseScope.GENERATION
    assert by_stage["python-pytest"][0] is ReuseScope.GENERATION
    python_probe = by_stage["python-pycache"][1]
    pytest_probe = by_stage["python-pytest"][1]
    assert python_probe is not None
    assert pytest_probe is not None
    assert python_probe.parent == ROOT / "cache/tools/python/pycache"
    assert pytest_probe.parent == ROOT / "cache/tools/python/pytest"
    assert by_stage["node-pnpm"][0] is ReuseScope.SHARED
    assert by_stage["rust-sccache"][0] is ReuseScope.SHARED
    assert by_stage["rust-sccache"][1] == ROOT / "cache/tools/rust/sccache/objects"


def test_missing_compiler_cache_keeps_cargo_on_its_first_bootstrap(monkeypatch, tmp_path) -> None:
    monkeypatch.setattr(cachetooling.shutil, "which", lambda _: None)
    monkeypatch.setattr(cachetooling, "record_use", lambda *args, **kwargs: None)
    config = CONFIG.model_copy(update={"root": tmp_path})

    environment = cachetooling.compiler_environment(config)

    assert CONFIG.environment.rustc_wrapper not in environment
    assert environment[CONFIG.environment.cargo_incremental] == "0"


def test_gate_compiles_without_incremental_sessions(monkeypatch) -> None:
    """A gate prefix is named by its source digest, and workspace units are
    salted by that path, so an incremental session is never read back: a
    changed source is a new prefix and an exact repeat is already fresh. The
    sessions were 75-83 GB of a 171-208 GB shared target, retention could not
    select them, and incremental output is the one kind sccache refuses."""
    monkeypatch.setattr(cachetooling.shutil, "which", lambda _: "/usr/bin/sccache")

    compiler = cachetooling.compiler_environment(CONFIG)

    assert CONFIG.toolchain.cargo_incremental is False
    assert compiler[CONFIG.environment.cargo_incremental] == "0"
    enabled = CONFIG.model_copy(
        update={"toolchain": CONFIG.toolchain.model_copy(update={"cargo_incremental": True})}
    )
    assert cachetooling.compiler_environment(enabled)[CONFIG.environment.cargo_incremental] == "1"


def test_bounded_builds_share_the_gate_incremental_policy(monkeypatch) -> None:
    """The bounded wrapper compiles into the same shared target. An agent
    worktree lives for one session, and its sessions (about 6 GB per checkout)
    were left behind for retention that never selected them."""
    monkeypatch.delenv(CACHE_POLICY.authority_environment, raising=False)
    bootstrap = gatelaunch.contained_environment(ROOT)

    assert bootstrap[gatelaunch.CARGO_INCREMENTAL] == "0"
    assert CONFIG.environment.cargo_incremental == gatelaunch.CARGO_INCREMENTAL


def test_dependency_free_bootstrap_matches_the_typed_tool_selection(monkeypatch) -> None:
    monkeypatch.delenv(CACHE_POLICY.authority_environment, raising=False)
    monkeypatch.setattr(cachetooling, "record_use", lambda *args, **kwargs: None)

    typed = cachetooling.environment(CONFIG, key="parity")
    bootstrap = gatelaunch.contained_environment(ROOT)

    assert bootstrap[gatelaunch.PYCACHE] == typed[cachetooling.PYTHONPYCACHEPREFIX]
    assert bootstrap[gatelaunch.PYTEST_ADDOPTS] == typed[cachetooling.PYTEST_ADDOPTS]
    assert bootstrap[gatelaunch.TMPDIR] == typed[gatelaunch.TMPDIR]
    assert bootstrap[gatelaunch.UV_CACHE] == typed[CONFIG.environment.uv_cache]
    assert bootstrap[gatelaunch.RUFF_CACHE] == typed[gatelaunch.RUFF_CACHE]
    assert bootstrap[gatelaunch.PNPM_STORE] == typed[CONFIG.environment.pnpm_store]
    compiler = cachetooling.compiler_environment(CONFIG)
    assert bootstrap[gatelaunch.SCCACHE_BASEDIRS] == compiler[CONFIG.environment.sccache_base_dirs]
    assert (
        bootstrap[gatelaunch.SCCACHE_CLIENT_SIDE]
        == compiler[CONFIG.environment.sccache_client_side]
    )
    assert (
        bootstrap[gatelaunch.SCCACHE_IDLE_TIMEOUT]
        == compiler[CONFIG.environment.sccache_idle_timeout]
    )


@pytest.mark.parametrize("other_compiler", [False, True])
def test_compiler_cache_server_is_scoped_to_the_gate_command(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, other_compiler: bool,
) -> None:
    paths = CachePaths(repository_root=tmp_path, policy=CACHE_POLICY)
    monkeypatch.setattr(cachetooling.cachelayout, "cache_paths", lambda _config: paths)
    monkeypatch.setattr(cachetooling.shutil, "which", lambda _: "/usr/bin/sccache")
    runner = RecordingRunner(ROOT)
    runner.observing = False
    resource = cachetooling.CompilerCache(CONFIG, runner)

    with shared_use(paths, "rust-sccache") if other_compiler else nullcontext(), held(resource):
        assert resource.environment()[CONFIG.environment.sccache_idle_timeout] == "0"

    assert [command.argv for command in runner.commands] == [
        ("sccache", "--dist-status"),
    ] + ([] if other_compiler else [
        ("sccache", "--stop-server"),
        (
            "uv", "run", "--project", CONFIG.suites.pytest.build_system_project,
            "--frozen", "--no-sync", "python", "-m", CONFIG.toolchain.reaper_module,
            "--program", CONFIG.toolchain.compiler_cache_command,
            "--socket-environment", CONFIG.environment.sccache_server_uds,
            "--cache-root", str(paths.stage("rust-sccache")),
            "--grace-seconds", str(CONFIG.toolchain.reaper_grace_seconds), "--wait-only",
        ),
    ])
    assert all(
        command.env[CONFIG.environment.sccache_base_dirs] == str(ROOT)
        for command in runner.commands
    )


def test_a_host_without_the_compiler_cache_never_starts_its_server(monkeypatch) -> None:
    """A hosted runner has no sccache. Once the environment always carried
    CARGO_INCREMENTAL, a non-empty environment stopped meaning "sccache is
    here": the stable 0.6.4 package build died on `sccache --stop-server`
    with FileNotFoundError before compiling anything."""
    monkeypatch.setattr(cachetooling.shutil, "which", lambda _: None)
    runner = RecordingRunner(ROOT)
    runner.observing = False
    resource = cachetooling.CompilerCache(CONFIG, runner)

    with held(resource):
        assert CONFIG.environment.rustc_wrapper not in resource.environment()

    assert runner.commands == []
