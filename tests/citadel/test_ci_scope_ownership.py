"""Hold CI job ownership and fail-closed scope classification."""

from __future__ import annotations

import shlex
from copy import deepcopy
from pathlib import Path
from typing import Any

import pytest
import yaml
from capsem_builder.gate.shellnodes import commands
from capsem_builder.gate.shellparse import parse
from capsem_builder.gate.tools.ci import classify_ci_scope

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ROOT / ".github" / "workflows" / "ci.yaml"

CI_SCOPE_RATIONALE = """\
Every tracked source path must name the CI jobs that own it. Missing jobs,
disabled jobs, and a classifier whose failure is discarded are equivalent to
unowned source: a rename can otherwise make required verification silently
stop running. Classification and the final aggregate job therefore fail
closed.
"""

ROUTER_COVERAGE_RATIONALE = (
    "The confined router's seccomp and SCM_RIGHTS tests require a real child process. "
    "Library-only Linux coverage silently excludes this security boundary."
)


def _router_subprocess_selected(script: str) -> bool:
    expected = ["cargo", "nextest", "run", "--locked", "-p", "capsem-router", "--test", "subprocess", "--profile", "ci"]
    return any(command.argv == tuple(expected) for command in commands(parse(script)))


def test_linux_executes_confined_router_subprocesses() -> None:
    script = (ROOT / "build_system/scripts/test/test-linux-rust.sh").read_text()
    assert _router_subprocess_selected(script), ROUTER_COVERAGE_RATIONALE
    assert not _router_subprocess_selected(script.replace("--test subprocess", "--lib")), ROUTER_COVERAGE_RATIONALE

REQUIRED_JOBS = frozenset(
    {
        "scope",
        "fast-gate",
        "test-linux",
        "test",
        "test-install",
        "test-foreign-package",
        "test-native-images",
        "test-kingslanding",
        "test-functional",
        "install-assets",
        "docs-build",
        "site-build",
        "release-site-build",
        "pr-gate",
    }
)
INDEPENDENT_JOBS = REQUIRED_JOBS - {"scope", "fast-gate", "pr-gate"}
REQUIRED_VARIABLES = {
    "test-linux": "TEST_LINUX_REQUIRED",
    "test": "TEST_MACOS_REQUIRED",
    "test-install": "TEST_INSTALL_REQUIRED",
    "test-foreign-package": "TEST_FOREIGN_PACKAGE_REQUIRED",
    "test-native-images": "TEST_NATIVE_IMAGES_REQUIRED",
    "test-kingslanding": "TEST_KINGSLANDING_REQUIRED",
    "test-functional": "TEST_FUNCTIONAL_REQUIRED",
    "install-assets": "INSTALL_ASSETS_REQUIRED",
    "docs-build": "DOCS_BUILD_REQUIRED",
    "site-build": "SITE_BUILD_REQUIRED",
    "release-site-build": "RELEASE_SITE_BUILD_REQUIRED",
}
SHARED_OWNERS = dict.fromkeys(
    ("test-foreign-package", "test-native-images", "test-kingslanding", "test-functional", "install-assets"),
    "test-install",
)
#: A job that waits for more than the scope, because it uses what they made.
OWNER_NEEDS = {
    "test-install": ["scope", "install-assets", "prepare-update-fixture", "publish-update-fixture"],
    "test-foreign-package": ["scope", "install-assets"],
}


def _workflow_problems(workflow: dict[str, Any]) -> list[str]:
    jobs = workflow.get("jobs")
    if not isinstance(jobs, dict):
        return ["workflow has no jobs mapping"]

    problems = [f"missing required CI job: {job}" for job in sorted(REQUIRED_JOBS - set(jobs))]
    for job_name in sorted(REQUIRED_JOBS & set(jobs)):
        job = jobs[job_name]
        if not isinstance(job, dict):
            problems.append(f"required CI job is not a mapping: {job_name}")
            continue
        condition = job.get("if")
        if condition is False or str(condition).strip().lower() in {
            "false",
            "${{ false }}",
            "${{false}}",
        }:
            problems.append(f"required CI job is disabled: {job_name}")

    final = jobs.get("pr-gate")
    if isinstance(final, dict):
        needs = final.get("needs", [])
        if isinstance(needs, str):
            needs = [needs]
        missing_needs = (REQUIRED_JOBS - {"pr-gate"}) - set(needs)
        problems.extend(
            f"pr-gate does not need required owner: {job}"
            for job in sorted(missing_needs)
        )

    scope_job = jobs.get("scope")
    steps = scope_job.get("steps", []) if isinstance(scope_job, dict) else []
    classifiers = [
        step
        for step in steps
        if isinstance(step, dict)
        and step.get("name") == "Classify changed path owners"
    ]
    if len(classifiers) != 1:
        problems.append(f"expected one CI scope classifier step, found {len(classifiers)}")
    else:
        classifier = classifiers[0]
        if classifier.get("continue-on-error") in {True, "true", "True"}:
            problems.append("CI scope classifier discards failure")
        run = classifier.get("run", "")
        if "python3 build_system/scripts/ci/classify-ci-scope.py --owners" not in run:
            problems.append("CI scope classifier does not call the owned script")
        if any(token in run for token in ("|| true", "; true", "set +e")):
            problems.append("CI scope classifier neutralizes a failing command")
    return problems


def _workflow() -> dict[str, Any]:
    loaded = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    assert isinstance(loaded, dict), CI_SCOPE_RATIONALE
    return loaded


def test_missing_required_job_is_rejected() -> None:
    workflow = _workflow()
    del workflow["jobs"]["test-linux"]
    assert _workflow_problems(workflow), CI_SCOPE_RATIONALE


def test_disabled_required_job_is_rejected() -> None:
    workflow = _workflow()
    workflow["jobs"]["test"]["if"] = "${{ false }}"
    assert _workflow_problems(workflow), CI_SCOPE_RATIONALE


def test_discarded_classifier_failure_is_rejected() -> None:
    workflow = _workflow()
    classifier = next(
        step
        for step in workflow["jobs"]["scope"]["steps"]
        if step.get("name") == "Classify changed path owners"
    )
    classifier["continue-on-error"] = True
    assert _workflow_problems(workflow), CI_SCOPE_RATIONALE


def test_final_gate_must_need_every_owner() -> None:
    workflow = _workflow()
    mutated = deepcopy(workflow)
    mutated["jobs"]["pr-gate"]["needs"].remove("site-build")
    assert _workflow_problems(mutated), CI_SCOPE_RATIONALE


def test_current_ci_workflow_is_owned_and_enforced() -> None:
    problems = _workflow_problems(_workflow())
    assert not problems, CI_SCOPE_RATIONALE + "\n" + "\n".join(problems)


def test_unit_coverage_includes_library_and_binary_targets() -> None:
    macos = next(
        step["run"]
        for step in _workflow()["jobs"]["test"]["steps"]
        if step.get("name") == "Unit tests with coverage"
    )
    from helpers.linux_rust import coverage_commands

    linux = "\n".join(shlex.join(command.argv) for command in coverage_commands(ROOT))
    for platform, script in (("macOS", macos), ("Linux", linux)):
        command = next(
            line for line in script.replace("\\\n", " ").splitlines()
            if line.strip().startswith("cargo llvm-cov nextest")
        )
        targets = set(shlex.split(command))
        assert {"--lib", "--bins"} <= targets, (
            f"{platform} must execute both library and binary unit tests; --bins alone "
            "silently drops DNS, security, logger, and foundation regression coverage"
        )


def test_guest_musl_builds_use_both_native_linux_c_toolchains() -> None:
    jobs = _workflow()["jobs"]
    linux = jobs["test-linux"]
    assert linux["runs-on"] == "${{ matrix.runner }}"
    assert linux["strategy"]["fail-fast"] is False
    assert linux["strategy"]["matrix"]["include"] == [
        {"runner": "ubuntu-24.04-arm", "architecture": "arm64", "guest_target": "aarch64-unknown-linux-musl"},
        {"runner": "ubuntu-24.04", "architecture": "x86_64", "guest_target": "x86_64-unknown-linux-musl"},
    ]
    steps = linux["steps"]
    build = next(step for step in steps if step.get("name") == "Build native musl guest binaries")
    assert build["run"] == 'cargo build --locked --release --target "$GUEST_TARGET" -p capsem-agent'
    assert build["env"] == {
        "GUEST_TARGET": "${{ matrix.guest_target }}",
        "CC_aarch64_unknown_linux_musl": "musl-gcc",
        "CC_x86_64_unknown_linux_musl": "musl-gcc",
    }
    provisioning = next(
        step for step in steps if step.get("name") == "Install Linux workspace lint prerequisites"
    )
    assert steps.index(provisioning) < steps.index(build)
    assert not any(
        "unknown-linux-musl -p capsem-agent" in step.get("run", "")
        for step in jobs["test"]["steps"]
    ), "macOS lacks the native musl C toolchain; both production guest targets belong to Linux"
    upload = next(step for step in steps if step.get("name") == "Upload test artifacts on failure (Linux)")
    assert "${{ matrix.architecture }}" in upload["with"]["name"]


def test_ci_jobs_are_selected_by_one_fail_closed_owner_stream() -> None:
    workflow = _workflow()
    jobs = workflow["jobs"]
    scope = jobs["scope"]
    assert scope["outputs"]["owners"] == "${{ steps.scope.outputs.owners }}"
    assert scope["steps"][0]["uses"].startswith("actions/checkout@")
    assert scope["steps"][0]["with"]["fetch-depth"] == 0
    classifier = next(
        step for step in scope["steps"] if step.get("name") == "Classify changed path owners"
    )
    assert classifier.get("continue-on-error") is None
    assert "git diff --name-only -z" in classifier["run"]
    assert classifier["run"].count(
        "build_system/scripts/ci/classify-ci-scope.py --owners"
    ) == 2
    assert ".github/workflows/ci.yaml" in classifier["run"]

    assert "if" not in jobs["fast-gate"]
    assert "needs" not in jobs["fast-gate"]
    for name in INDEPENDENT_JOBS:
        # No job waits for the fast gate: that put its hour in front of the
        # longest proof on every pull request. `pr-gate` requires both.
        owner = SHARED_OWNERS.get(name, name)
        expected = OWNER_NEEDS.get(name, "scope")
        assert jobs[name]["needs"] == expected
        selected = f"contains(fromJSON(needs.scope.outputs.owners), '{owner}')"
        if name == "test-install":
            # Also runs where no update fixture is published; every result it
            # accepts is pinned by test_preview_publication_is_isolated.py.
            assert selected in jobs[name]["if"]
        else:
            assert jobs[name]["if"] == f"${{{{ {selected} }}}}"


def test_pr_gate_receives_owner_selection_and_every_job_result() -> None:
    workflow = _workflow()
    gate = workflow["jobs"]["pr-gate"]
    assert set(gate["needs"]) == (REQUIRED_JOBS | {"scope"}) - {"pr-gate"}
    require = next(step for step in gate["steps"] if step.get("name") == "Require all CI jobs")
    env = require["env"]
    assert env["CI_OWNERS"] == "${{ needs.scope.outputs.owners }}"
    assert env["SCOPE_RESULT"] == "${{ needs.scope.result }}"
    for name in INDEPENDENT_JOBS:
        owner = SHARED_OWNERS.get(name, name)
        variable = REQUIRED_VARIABLES[name]
        assert env[variable] == (
            f"${{{{ contains(fromJSON(needs.scope.outputs.owners), '{owner}') }}}}"
        )


def _push_paths(name: str) -> set[str]:
    document = yaml.safe_load((ROOT / ".github" / "workflows" / name).read_text())
    trigger = document.get("on") or document.get(True)
    return set(trigger["push"]["paths"])


def test_docs_metrics_refresh_on_every_main_source_update() -> None:
    # Statistics include every source tree and Git history, so every main
    # update owns docs output even when it does not edit a docs input path.
    trigger = yaml.safe_load((WORKFLOW.parent / "docs.yaml").read_text())[True]
    assert trigger["push"] == {"branches": ["main"]}, CI_SCOPE_RATIONALE


def _has_complete_history(steps: list[dict[str, Any]]) -> bool:
    checkouts = [row for row in steps if row.get("uses", "").startswith("actions/checkout@")]
    return bool(checkouts) and all(row.get("with", {}).get("fetch-depth") == 0 for row in checkouts)


@pytest.mark.parametrize("workflow,job", [("fast-gate.yaml", "static"), ("ci.yaml", "docs-build"), ("docs.yaml", "build")])
def test_docs_collectors_receive_complete_history(workflow: str, job: str) -> None:
    document = yaml.safe_load((WORKFLOW.parent / workflow).read_text())
    assert _has_complete_history(document["jobs"][job]["steps"]), (
        "Documentation metrics sample initial and monthly source history; a shallow "
        "checkout silently replaces that evidence with one recent commit. " + CI_SCOPE_RATIONALE
    )


@pytest.mark.parametrize("depth", [None, 1, 5])
def test_docs_history_guard_rejects_missing_or_shallow_depth(depth: int | None) -> None:
    steps = [{"uses": "actions/checkout@pinned", "with": {"fetch-depth": 0}}]
    assert _has_complete_history(steps)
    if depth is None:
        steps[0].pop("with")
    else:
        steps[0]["with"]["fetch-depth"] = depth
    assert not _has_complete_history(steps)


def test_marketing_deployment_runs_only_for_owned_and_shared_inputs() -> None:
    script_root = "build_system/scripts"
    shared = {
        "README.md",
        "web/diagrams/**",
        f"{script_root}/web/check-web-surface.sh",
        f"{script_root}/build/lib/exec_lock.sh",
    }
    assert _push_paths("site.yaml") == shared | {
        ".github/workflows/site.yaml",
        "web/marketing/**",
        "web/graphics/**",
    }


@pytest.mark.parametrize("path", (
    "third_party/rust/vte/src/ansi.rs", "third_party/rust/vte/Cargo.toml",
    "third_party/rust/alacritty_terminal/LICENSE-APACHE",
))
def test_vendored_terminal_changes_require_the_product_ci_jobs(path: str) -> None:
    assert (ROOT / path).is_file()
    assert classify_ci_scope.ci_scopes((path,)) == {"rust_guest_config"}
    assert classify_ci_scope.ci_owners((path,)) == classify_ci_scope.PRODUCT_JOBS | classify_ci_scope.FAST_AND_FINAL


@pytest.mark.parametrize("path", ("third_party/python/library.py", "third_party/rusty/library.rs"))
def test_unknown_vendor_subtrees_still_fail_closed(path: str) -> None:
    with pytest.raises(ValueError, match="unowned"):
        classify_ci_scope.ci_scopes((path,))
