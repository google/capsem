"""A linked SDK must be built before every frontend consumer, including cold CI."""

from __future__ import annotations

import argparse
import json
from copy import deepcopy
from dataclasses import replace
from types import SimpleNamespace

import pytest
import yaml
from capsem_builder.gate.actions import Run
from capsem_builder.gate.devloop import DevCommand
from capsem_builder.gate.hostpackage import BuildUiCommand
from citadel.test_sdk_quality import CONFIG, ROOT
from helpers.gate import RecordingRunner, gate_plan

RATIONALE = (
    "The UI imports the compiled SDK. Declare its install and build before UI "
    "checks/bundles; a warm dist directory must not hide a broken clean build, "
    "and concurrent packing must not delete files a frontend consumer is reading."
)


def _ancestors(plan, label: str) -> set[str]:
    pending = list(plan.after_of(label))
    found: set[str] = set()
    while pending:
        dependency = pending.pop()
        if dependency not in found:
            found.add(dependency)
            pending.extend(plan.after_of(dependency))
    return found


def _assert_order(plan, node: str, build: str, consumers: tuple[str, ...]) -> None:
    assert node in _ancestors(plan, build), RATIONALE
    assert all(build in _ancestors(plan, consumer) for consumer in consumers), RATIONALE
    assert any(
        isinstance(action, Run)
        and action._command.cwd == CONFIG.path(CONFIG.sdk_typescript.project)
        and action._command.argv == CONFIG.toolchain.node_install
        and action._command.env == dict(CONFIG.toolchain.node_env)
        for action in plan.step_named(node).actions
    ), RATIONALE


@pytest.mark.parametrize("command", [
    "candidate", "test-candidate", "test-fast", "test-functional", "test-static", "test-artifacts", "test-glowup",
])
def test_sdk_dist_has_one_writer_before_every_consumer(command: str) -> None:
    plan = gate_plan(command)
    compilations = [node.label for node in plan.steps for action in node.actions
                    if isinstance(action, Run)
                    and action._command.cwd == CONFIG.path(CONFIG.sdk_typescript.project)
                    and action._command.argv == ("pnpm", "run", "build")]
    assert len(compilations) == 1, RATIONALE
    compiled = compilations[0]
    for node in plan.steps:
        for action in node.actions:
            if not isinstance(action, Run):
                continue
            argv = action._command.argv
            packing = action._command.cwd == CONFIG.path(CONFIG.sdk_typescript.project) and argv[:2] == ("pnpm", "pack")
            consumer = node.label.endswith(("web.frontend-build", "web.frontend-verify", "web.frontend-bundle",
                                            "mcp.typescript.build", "mcp.typescript.tests"))
            if packing:
                assert "--config.ignore-scripts=true" in argv, RATIONALE
            if packing or consumer:
                assert compiled in _ancestors(plan, node.label), RATIONALE


@pytest.mark.parametrize(("command", "prefix", "consumers"), [
    ("test-fast", "fast", ("fast.web.frontend-build", "fast.web.frontend-verify")),
    ("test-static", "static", ("static.web.frontend-bundle",)),
    ("test-artifacts", "artifacts", ("artifacts.web.frontend-bundle",)),
])
def test_sdk_build_precedes_all_frontend_consumers(command: str, prefix: str, consumers: tuple[str, ...]) -> None:
    plan = gate_plan(command)
    build = "fast.sdk.typescript.build" if prefix == "fast" else "sdk.typescript.bundle"
    _assert_order(plan, f"{prefix}.toolchain.node", build, consumers)


@pytest.mark.parametrize("surface", [surface for surface in CONFIG.devloop.surfaces if surface != "tui"])
def test_development_frontends_build_the_sdk(surface: str) -> None:
    plan = DevCommand(RecordingRunner(ROOT), argparse.Namespace(surface=surface, args=[]))._describe()
    _assert_order(plan, "toolchain.node", "sdk.typescript.bundle", (surface,))


def test_desktop_build_compiles_sdk_before_embedding_frontend() -> None:
    plan = BuildUiCommand(RecordingRunner(ROOT), argparse.Namespace(profile="debug"))._describe()
    bundle = next(step.label for step in plan.steps
                  if any(CONFIG.frontend.build_script in line for line in step.render()))
    _assert_order(plan, "toolchain.node", "sdk.typescript.bundle", (bundle, "app.debug"))
    assert bundle in plan.after_of("app.debug"), RATIONALE


def test_sealed_linux_frontend_builds_the_current_sdk_first() -> None:
    runner = (ROOT / "build_system/scripts/test/test-linux-rust.sh").read_text()
    base = (ROOT / "build_system/docker/Dockerfile.linux-rust-base").read_text()

    sdk_install = "pnpm --dir sdk/typescript install --frozen-lockfile"
    sdk_build = "pnpm --dir sdk/typescript run build"
    frontend_install = "pnpm --dir web/app install --frozen-lockfile"
    frontend_build = "check-web-surface.sh frontend-build"
    assert runner.index(sdk_install) < runner.index(sdk_build), RATIONALE
    assert runner.index(frontend_install) < runner.index(frontend_build), RATIONALE
    assert sdk_build in runner and runner.index(sdk_build) < runner.index(frontend_build), RATIONALE
    assert "COPY sdk/typescript /src/sdk/typescript" in base, RATIONALE
    assert base.index("COPY sdk/typescript") < base.index("COPY web/app"), RATIONALE
    assert "sdk/typescript/pnpm-lock.yaml" in CONFIG.hostimage.identity_inputs, RATIONALE
    from helpers.linux_rust import coverage_commands

    coverage = next(command.argv for command in coverage_commands(ROOT) if command.argv[:3] == ('cargo', 'llvm-cov', 'nextest'))
    assert '--workspace' in coverage and '-p' not in coverage, RATIONALE


def test_release_package_builds_the_current_sdk_before_the_frontend() -> None:
    script = (ROOT / CONFIG.package.build_script).read_text()
    dockerfile = (ROOT / CONFIG.package.builder.dockerfile).read_text()

    sdk_install = "pnpm --dir sdk/typescript install --offline --frozen-lockfile"
    sdk_build = "pnpm --dir sdk/typescript run build"
    frontend_install = "pnpm --dir web/app install --offline --frozen-lockfile"
    frontend_build = "check-web-surface.sh frontend-build"

    assert sdk_install in script and script.index(sdk_install) < script.index(sdk_build), RATIONALE
    assert sdk_build in script and script.index(sdk_build) < script.index(frontend_build), RATIONALE
    assert frontend_install in script and script.index(frontend_install) < script.index(frontend_build), RATIONALE
    assert "COPY sdk/typescript/package.json sdk/typescript/pnpm-lock.yaml" in dockerfile, RATIONALE
    assert "cd sdk/typescript && pnpm fetch --frozen-lockfile" in dockerfile, RATIONALE
    for path in ("sdk/typescript/package.json", "sdk/typescript/pnpm-lock.yaml"):
        assert path in CONFIG.package.builder.identity_inputs, RATIONALE
    for path in ("sdk/typescript/node_modules", "sdk/typescript/dist"):
        assert path in CONFIG.package.writable_paths, RATIONALE


def test_npm_mcp_waits_for_the_linked_sdk_build() -> None:
    plan = gate_plan("test-fast")
    for consumer in ("fast.mcp.typescript.tests", "fast.mcp.typescript.build"):
        assert "fast.sdk.typescript.build" in _ancestors(plan, consumer), RATIONALE


@pytest.mark.parametrize("removed", ["install", "build", "verify"])
def test_missing_sdk_predecessors_are_rejected(removed: str) -> None:
    plan = gate_plan("test-fast")
    build = "fast.sdk.typescript.build"
    victim = build if removed == "install" else f"fast.web.frontend-{removed}"
    broken = SimpleNamespace(step_named=plan.step_named,
                             after_of=lambda label: set() if label == victim else plan.after_of(label))
    with pytest.raises(AssertionError, match="compiled SDK"):
        _assert_order(broken, "fast.toolchain.node", build,
                      ("fast.web.frontend-build", "fast.web.frontend-verify"))


def test_mcp_install_cannot_stand_in_for_the_sdk_install() -> None:
    plan = gate_plan("test-fast")
    node = plan.step_named("fast.toolchain.node")
    broken_node = replace(node, actions=tuple(
        action for action in node.actions
        if not (isinstance(action, Run)
                and action._command.cwd == CONFIG.path(CONFIG.sdk_typescript.project)
                and action._command.argv == CONFIG.toolchain.node_install)
    ))
    assert len(broken_node.actions) == len(node.actions) - 1
    broken = SimpleNamespace(
        step_named=lambda label: broken_node if label == node.label else plan.step_named(label),
        after_of=plan.after_of,
    )
    with pytest.raises(AssertionError, match="compiled SDK"):
        _assert_order(broken, node.label, "fast.sdk.typescript.build",
                      ("fast.web.frontend-build", "fast.web.frontend-verify"))


def _assert_ci(workflow: dict) -> None:
    for job in workflow["jobs"].values():
        steps = job.get("steps", [])
        for index, consumer in enumerate(steps):
            if "check-web-surface.sh frontend-" not in consumer.get("run", ""):
                continue
            commands = [line for step in steps[:index]
                        if step.get("working-directory") == CONFIG.sdk_typescript.project
                        for line in step.get("run", "").splitlines()]
            assert "pnpm install --frozen-lockfile" in commands, RATIONALE
            assert "pnpm run build" in commands, RATIONALE
            assert commands.index("pnpm install --frozen-lockfile") < commands.index("pnpm run build"), RATIONALE


@pytest.mark.parametrize("filename", ["ci.yaml", "release.yaml"])
def test_direct_frontend_ci_builds_install_and_compile_sdk(filename: str) -> None:
    workflow = yaml.safe_load((ROOT / ".github/workflows" / filename).read_text())
    _assert_ci(workflow)
    broken = deepcopy(workflow)
    for job in broken["jobs"].values():
        job["steps"] = [step for step in job.get("steps", [])
                        if step.get("name") != "Build TypeScript SDK for frontend consumers"]
    with pytest.raises(AssertionError, match="compiled SDK"):
        _assert_ci(broken)


def _assert_ci_web_builds(workflow: dict) -> None:
    """A job that builds the web app outside the gate builds its SDK first."""
    for job in workflow["jobs"].values():
        lines = [line.strip() for step in job.get("steps", []) for line in step.get("run", "").splitlines()]
        for index, line in enumerate(lines):
            if line == "pnpm --dir web/app run build":
                assert "pnpm --dir sdk/typescript run build" in lines[:index], RATIONALE


def test_ci_browser_job_builds_the_sdk_before_the_web_app() -> None:
    source = (ROOT / ".github/workflows/ci.yaml").read_text()
    assert "pnpm --dir web/app run build" in source
    _assert_ci_web_builds(yaml.safe_load(source))
    broken = source.replace("pnpm --dir sdk/typescript run build", "true")
    with pytest.raises(AssertionError, match="compiled SDK"):
        _assert_ci_web_builds(yaml.safe_load(broken))


def test_ui_dependency_uses_public_compiled_package_exports() -> None:
    ui = json.loads((ROOT / "web/app/package.json").read_text())
    assert ui["dependencies"]["@capsem/sdk"] == "link:../../sdk/typescript", RATIONALE
    sdk = json.loads((ROOT / CONFIG.sdk_typescript.manifest).read_text())
    for subpath in (".", "./models", "./operations", "./transport"):
        entry = sdk["exports"][subpath]
        assert entry["types"].startswith("./dist/") and entry["types"].endswith(".d.ts"), RATIONALE
        assert entry["import"].startswith("./dist/") and entry["import"].endswith(".js"), RATIONALE
