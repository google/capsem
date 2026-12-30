"""Release gate identity, toolchain, and publication-order contracts."""

from __future__ import annotations

import re
import subprocess
import tomllib
from pathlib import Path

import pytest
from helpers.gate import plan_ancestors

PROJECT_ROOT = Path(__file__).resolve().parents[3]
WORKFLOWS = PROJECT_ROOT / ".github" / "workflows"
PINNED_RUST = "1.97.1"


def _read(path: str) -> str:
    return (PROJECT_ROOT / path).read_text(encoding="utf-8")


def _job_block(workflow: str, name: str) -> str:
    match = re.search(
        rf"(?ms)^  {re.escape(name)}:\n(?P<body>.*?)(?=^  [a-zA-Z0-9_-]+:\n|\Z)",
        workflow,
    )
    assert match is not None, f"workflow job {name!r} missing"
    return match.group(0)


def test_install_test_inherits_uv_through_its_exact_local_helper() -> None:
    """One parent owns uv; neither sealed child resolves a second image."""
    from capsem_builder.gate import config as gate_config

    parent = _read("build_system/docker/Dockerfile.host-builder")
    helper = _read("build_system/docker/Dockerfile.install-builder")
    child = _read("build_system/docker/Dockerfile.install-test")
    config = gate_config.load(PROJECT_ROOT)

    assert "FROM ${UV_IMAGE} AS uv-runtime" in parent
    assert "COPY --from=uv-runtime /uv /uvx /usr/local/bin/" in parent
    assert re.fullmatch(r"[^\s@]+@sha256:[0-9a-f]{64}", config.hostimage.uv_image)
    assert helper.count("FROM ${BASE} AS dependency-fetch") == 1
    assert "COPY --from=dependency-fetch /usr/local/ /usr/local/" in helper
    assert "FROM ${BASE}" in child
    assert "astral-sh/uv" not in helper
    assert "astral-sh/uv" not in child


def test_install_helper_prefetch_can_load_the_rust_sdk_workspace_member() -> None:
    """The copied root workspace must remain loadable during locked Cargo fetch."""
    from capsem_builder.gate import config as gate_config

    helper = _read("build_system/docker/Dockerfile.install-builder")
    builder = gate_config.load(PROJECT_ROOT).install.builder

    assert "COPY sdk/rust/Cargo.toml /prefetch/sdk/rust/Cargo.toml" in helper
    assert ": > /prefetch/sdk/rust/src/lib.rs" in helper
    assert "sdk/rust/Cargo.toml" in builder.identity_inputs


def selected_tools(job: str) -> set[str]:
    """The crates a job installs, resolved through the sets it names.

    A job used to spell its tools; now it names a set and
    `build_system/scripts/ci/gate-tool-list.py` derives them, so a guard asking "does this job
    install X" has to resolve the same way. That indirection is the point: the
    membership lives in one file, and a job cannot quietly hold a different
    subset from another job running the same suite.
    """
    import re
    import tomllib

    declared = tomllib.loads((PROJECT_ROOT / "config" / "gate.toml").read_text(encoding="utf-8"))[
        "toolchain"
    ]["sets"]
    chosen: set[str] = set()
    for match in re.findall(r"--sets ([a-z,]+)", job):
        for label in match.split(","):
            chosen.update(declared[label])
    return chosen


def test_every_fresh_ci_test_runner_preinstalls_the_exact_nextest() -> None:
    pin = "cargo-nextest"
    jobs = (
        (
            "fast-gate.yaml",
            "static",
            "Materialize locked qualification dependencies",
            "just fast-test",
        ),
        ("ci.yaml", "test-linux", None, "just test-linux-rust"),
        ("ci.yaml", "test", None, "cargo llvm-cov nextest"),
        (
            "release.yaml",
            "test-binary-pairing",
            "Prove Linux sandbox boundary",
            "just qualify-binaries",
        ),
        (
            "release-assets.yaml",
            "test-runtime-pairing",
            "Prove Linux sandbox boundary",
            "just qualify-assets",
        ),
    )

    marker = "build_system/scripts/ci/gate-tool-list.py"
    for workflow_name, job_name, seal, consumer in jobs:
        job = _job_block(_read(f".github/workflows/{workflow_name}"), job_name)
        assert pin in selected_tools(job), f"{workflow_name}:{job_name} does not install {pin}"
        assert job.index(marker) < job.index(consumer)
        if seal is not None:
            assert job.index(marker) < job.index(seal) < job.index(consumer)


def test_every_runner_of_the_broad_suite_installs_what_that_suite_shells_out_to() -> None:
    """The gap the `b3sum` failure came through.

    One guard checked that *every* runner installs `cargo-nextest`. Another
    checked that *one* job installs `b3sum`. Neither said that a job installs
    what the suite it runs actually invokes, so the binary pairing gate went
    without `b3sum` while running the same broad suite as the fast gate -- and
    three asset-integrity tests failed on a missing tool ten minutes into a
    release where every binary had already built and installed.
    """
    needed = {"cargo-nextest", "b3sum"}
    runners = (
        ("fast-gate.yaml", "static"),
        ("ci.yaml", "test"),
        ("release.yaml", "test-binary-pairing"),
        ("release-assets.yaml", "test-runtime-pairing"),
    )
    missing = []
    for workflow_name, job_name in runners:
        job = _job_block(_read(f".github/workflows/{workflow_name}"), job_name)
        absent = sorted(needed - selected_tools(job))
        if absent:
            missing.append(f"{workflow_name}:{job_name} lacks {absent}")
    assert not missing, "these run the broad suite without the tools it invokes: " + "; ".join(
        missing
    )


def test_host_builder_installs_the_same_exact_nextest() -> None:
    from capsem_builder.gate import config as gate_config
    from capsem_builder.gate import hostimage

    config = gate_config.load(PROJECT_ROOT)
    host_builder = _read("build_system/docker/Dockerfile.host-builder")
    argument = next(
        name for name, tool in config.hostimage.cargo_tool_args.items() if tool == "cargo-nextest"
    )
    package, version = hostimage.cargo_tool(config=config, argument=argument)

    assert package == "cargo-nextest"
    assert version
    assert f'cargo install {package} --version "${{{argument}}}" --locked' in host_builder
    assert f"ARG {argument}" in host_builder


def test_just_test_holds_source_state_stable_without_archiving_benchmarks() -> None:
    """Both HEAD and the working-tree digest are captured before and compared
    after: a gate that qualified a HEAD nobody has, or a tree edited halfway
    through, proved nothing about any particular version."""
    import argparse

    from capsem_builder.gate import cli  # noqa: F401 - registers every command
    from capsem_builder.gate import config as gate_config
    from capsem_builder.gate.command import GateCommand
    from capsem_builder.gate.proc import Runner

    root = Path(__file__).resolve().parents[3]
    config = gate_config.load(root)
    command = GateCommand.registry["candidate"](
        Runner(root), argparse.Namespace(dry_run=False, graph=False, timing=False)
    )

    assert "capsem-gate candidate" in _read("justfile")

    # The source state is bracketed by two steps rather than read while the
    # plan is built: a value captured during construction names whatever was
    # checked out when the description was assembled, not what ran.
    labels = list(command._describe().labels)
    assert labels[0] == "source.record"
    assert labels[-1] == "source.verify"
    assert config.candidate.source_digest_script.endswith("source-state-digest.py")

    # Colima is given back on every path, including the aborted one -- which is
    # why it is a resource and not a step, and why the shell wrapper that used
    # to cover only part of the gate is gone.
    from helpers.gate import RecordingRunner

    held = {resource.name for resource in command.resources(RecordingRunner(PROJECT_ROOT))}
    assert {"colima", "orphan-accounting", "failure-evidence"} <= held

    # Declared in `[environment]`, which Workspace exports and Service reads.
    # This asserted the literal was spelled in `workspace.py`; both spelled it
    # separately, so an isolated workspace could export one name while the
    # daemon inside it honoured another.
    from capsem_builder.gate import config as gate_config

    names = gate_config.load(PROJECT_ROOT).environment
    assert names.benchmark_root == "CAPSEM_BENCHMARK_OUTPUT_ROOT"
    assert "environment.benchmark_root" in _read("build_system/builder/gate/workspace.py") or (
        "names.benchmark_root" in _read("build_system/builder/gate/workspace.py")
    )
    assert config.workspace.benchmark_root == "cache/target/tests/benchmarks"
    assert "benchmarks/**/data_*.json" in _read(".gitignore")


def _gate_plan():
    """The complete gate, as one plan.

    These contracts were written against `_test-candidate`'s shell body. The
    ordering they are about is edges in a single graph now, so it is read from
    there -- which also means they cover the whole gate rather than the part
    that happened to live in one recipe.
    """
    import argparse

    from capsem_builder.gate import cli  # noqa: F401 - registers every command
    from capsem_builder.gate.command import GateCommand
    from helpers.gate import RecordingRunner

    return GateCommand.registry["candidate"](
        RecordingRunner(Path(__file__).resolve().parents[3]),
        argparse.Namespace(dry_run=False, graph=False, timing=False),
    )._describe()


def _step_at(labels: list[str], fragment: str) -> int:
    for position, label in enumerate(labels):
        if fragment in label:
            return position
    raise AssertionError(f"no step matching {fragment!r} in:\n  " + "\n  ".join(labels))


def test_gate_run_retains_the_vm_performance_recordings_it_produces() -> None:
    """`functional` writes the VM recordings and `glowup` runs after it.

    While the wipe lived in the per-module runner, the later module deleted the
    earlier one's numbers, so a full gate produced a complete set and then threw
    most of it away. It is cleared exactly once, in the preparation phase,
    before any module runs.
    """
    from capsem_builder.gate import config as gate_config

    root = Path(__file__).resolve().parents[3]
    config = gate_config.load(root)
    plan = _gate_plan()
    labels = list(plan.labels)
    workspace = (root / "build_system/builder/gate/workspace.py").read_text(encoding="utf-8")

    assert config.workspace.benchmark_root == "cache/target/tests/benchmarks"
    # The workspace deliberately does not clear it on acquire: one gate runs
    # several modules through one workspace.
    assert "Deliberately not the benchmark root" in workspace

    cleared = _step_at(labels, "prepare.cache-enforcement")
    assert cleared < labels.index("functional.content")
    assert cleared < _step_at(labels, "glowup.")
    for label in labels:
        if label.startswith("functional.") and label != "functional.sdk.rust.example":
            assert "prepare.cache-enforcement" in plan_ancestors(plan, label), label


def test_full_gate_runs_capsem_bench_baseline_exactly_once() -> None:
    """One recorded baseline for the runtime, and exactly one.

    Two files launching VMs at once measure each other rather than Capsem,
    which is why the baseline claims `apple_vz` and runs alone.
    """
    plan = _gate_plan()
    matching = [label for label in plan.labels if label.endswith("pytest.benchmark")]

    assert len(matching) == 1, f"{len(matching)} recorded baselines, expected one"
    step = plan.step_named(matching[0])
    assert {e.name: e.shared for e in step.contends}["apple_vz"] is False, "the baseline runs alone"


def test_full_gate_serializes_host_snapshot_files_without_dropping_coverage() -> None:
    """The snapshot files run once, alone, and are excluded from the parallel run.

    Production has one service and one service-scoped save/restore lock; an
    xdist worker per service does not reproduce that. Run in both places they
    would run twice, once in the way that proves nothing.
    """
    from capsem_builder.gate import config as gate_config
    from capsem_builder.gate import pytestsuite

    root = Path(__file__).resolve().parents[3]
    config = gate_config.load(root)

    broad = pytestsuite.broad(config).argv(config)
    snapshot = pytestsuite.host_snapshot(config)

    for path in config.suites.pytest.host_snapshot_serial:
        assert f"--ignore={path}" in broad, f"{path} runs twice"
        assert path in snapshot.argv(config)

    assert config.suites.pytest.stop_at_first in broad
    assert {e.name: e.shared for e in snapshot.contends} == {
        "host_service": False,
        "apple_vz": False,
        "workspace_binaries": True,
    }
    assert not snapshot.parallel

    labels = list(_gate_plan().labels)
    assert (
        _step_at(labels, "pytest.broad")
        < _step_at(labels, "pytest.host-snapshot")
        < _step_at(labels, "pytest.timing")
    )


def test_local_gate_bootstraps_docker_before_cache_enforcement() -> None:
    """Runtime cache enforcement needs the Docker daemon inventory."""
    labels = list(_gate_plan().labels)

    assert _step_at(labels, "prepare.bootstrap") < _step_at(labels, "prepare.cache-enforcement")


def test_macos_full_gate_holds_a_system_sleep_assertion() -> None:
    """A forty-minute run that dies at minute thirty because the machine slept
    proves nothing, and by then it is usually unattended."""
    from capsem_builder.gate import config as gate_config

    settings = gate_config.load(PROJECT_ROOT).candidate

    assert settings.keep_awake_command[0] == "caffeinate"
    assert settings.keep_awake_marker == "CAPSEM_TEST_CAFFEINATED"
    assert "keep_awake" in _read("build_system/builder/gate/candidate.py")


def test_toolchain_and_workflow_inputs_are_immutable_and_consistent() -> None:
    from capsem_builder.gate import config as gate_config

    toolchain = tomllib.loads(_read("rust-toolchain.toml"))
    assert toolchain["toolchain"]["channel"] == PINNED_RUST

    workflow_text = "\n".join(path.read_text(encoding="utf-8") for path in WORKFLOWS.glob("*.yaml"))
    assert "dtolnay/rust-toolchain@stable" not in workflow_text
    assert "toolchain: stable" not in workflow_text
    for block in workflow_text.split("uses: dtolnay/rust-toolchain@")[1:]:
        step = block.split("\n      - ", maxsplit=1)[0]
        assert f"toolchain: {PINNED_RUST}" in step
    for block in workflow_text.split("uses: taiki-e/install-action@")[1:]:
        step = block.split("\n      - ", maxsplit=1)[0]
        tool_line = next(line for line in step.splitlines() if "tool:" in line)
        handed = tool_line.split("tool:", maxsplit=1)[1].strip()
        # Derived from `[toolchain.sets]` rather than pinned in YAML. The
        # versions are still exact; they are just declared once, where the rest
        # of the toolchain is. See tests/citadel/test_ci_tools_come_from_config.
        assert handed == "${{ steps.gate_tools.outputs.list }}", handed

    builder = _read("build_system/docker/Dockerfile.host-builder")
    config = gate_config.load(PROJECT_ROOT)
    assert "FROM ${RUST_IMAGE} AS rust-toolchain" in builder
    assert PINNED_RUST in config.hostimage.rust_image
    assert 'case "$rustc_version" in "rustc ${RUST_TOOLCHAIN} "*)' in builder
    assert "--default-toolchain stable" not in builder and "rustup.rs" not in builder

    bootstrap = _read("bootstrap.sh")
    assert '--default-toolchain "$CAPSEM_RUST_TOOLCHAIN"' in bootstrap
    assert 'capsem_rust_toolchain "$SCRIPT_DIR/rust-toolchain.toml"' in bootstrap
    assert f"--default-toolchain {PINNED_RUST}" not in bootstrap
    assert "--default-toolchain stable" not in bootstrap

    uses_pattern = re.compile(r"^\s*- uses:\s+([^\s#]+)", re.MULTILINE)
    upload_refs: set[str] = set()
    failures: list[str] = []

    for path in WORKFLOWS.glob("*.yaml"):
        text = path.read_text(encoding="utf-8")
        for use in uses_pattern.findall(text):
            if use.startswith("./"):
                continue
            action, separator, ref = use.partition("@")
            if separator != "@" or re.fullmatch(r"[0-9a-f]{40}", ref) is None:
                failures.append(f"{path.name}: {use}")
            if action == "actions/upload-artifact":
                upload_refs.add(ref)

    assert failures == []
    assert len(upload_refs) == 1

    security_audit = _read(".github/workflows/security-audit.yaml")
    assert "schedule:" in security_audit
    assert "cron:" in security_audit
    assert "workflow_dispatch:" in security_audit
    osv = security_audit.index("audit-dependencies.py")
    rustsec = security_audit.index("check-cargo-audit.py")
    assert osv < rustsec
    # It audits the lockfiles that ship, not a fresh resolution of them, and
    # it runs daily: a new advisory on unchanged dependencies opens no PR.
    assert "generate-lockfile" not in security_audit
    assert 'cron: "17 9 * * *"' in security_audit


def test_host_builder_base_images_are_immutable() -> None:
    """A sealed rebuild must resolve exact bytes, not refresh mutable tags."""
    from capsem_builder.gate import config as gate_config

    config = gate_config.load(PROJECT_ROOT)
    builder = _read("build_system/docker/Dockerfile.host-builder")
    bases = [line.split()[1] for line in builder.splitlines() if line.startswith("FROM ")]
    dynamic = {"${RUST_IMAGE}", "${UV_IMAGE}"}

    assert bases
    assert {base for base in bases if base.startswith("${")} == dynamic
    assert all("@sha256:" in base for base in bases if base not in dynamic), bases
    assert all(
        re.fullmatch(r"[^\s@]+@sha256:[0-9a-f]{64}", image)
        for image in (config.hostimage.rust_image, config.hostimage.uv_image)
    )


def test_every_guest_builder_base_is_an_exact_platform_child_manifest() -> None:
    """A mutable tag lets a warm host and a cold release runner build different bytes."""
    from capsem_builder.gate import config as gate_config
    from capsem_builder.image.config import load_guest_config

    root = Path(__file__).resolve().parents[3]
    config = gate_config.load(root)
    build = load_guest_config(root / config.imagebuild.source_config).build
    refs = {
        image
        for arch in build.architectures.values()
        for image in (arch.base_image, arch.rust_builder_base_image)
    }

    assert len(refs) == 2 * len(build.architectures)
    for arch in build.architectures.values():
        for image in (arch.base_image, arch.rust_builder_base_image):
            repository, digest = image.rsplit("@sha256:", 1)
            assert repository
            assert len(digest) == 64
            assert digest == digest.lower()


def test_host_builder_trusts_the_bind_mounted_source_checkout() -> None:
    """On Linux CI the checkout's owner is not the image's user, so git rejects
    the mount as dubious ownership -- and `build.rs` answers that by embedding
    `unknown` rather than failing, which is how a binary with no source identity
    reaches the provenance check.

    The mount path is config now, and the probe that reproduces the condition
    is a step rather than a hope.
    """
    from capsem_builder.gate import config as gate_config

    root = Path(__file__).resolve().parents[3]
    config = gate_config.load(root)
    builder = _read(config.hostimage.dockerfile)

    assert f"git config --system --add safe.directory {config.hostimage.mount}" in builder
    # Was two asserts on another module's *source text*. Those break on every
    # behaviour-preserving refactor and pass on behaviour-changing ones, which
    # is the wrong way round -- six of them broke at once earlier in this work.
    # The probe they named existed so a container reading a bind-mounted
    # checkout would not embed an "unknown" build hash; no lane mounts the
    # checkout now, so the property is that the revision arrives as a declared
    # input, asserted against the value rather than the text.
    assert config.environment.package.build_revision == "CAPSEM_BUILD_REVISION"
    assert config.hostimage.mount == "/src"


def test_remote_cache_images_are_immutable() -> None:
    policy = tomllib.loads(_read("config/cache.toml"))
    floating: list[str] = []

    def visit(value: object) -> None:
        if isinstance(value, dict):
            for child in value.values():
                visit(child)
        elif isinstance(value, list):
            for child in value:
                visit(child)
        elif (
            isinstance(value, str) and value.endswith(":latest") and not value.startswith("capsem-")
        ):
            floating.append(value)

    visit(policy)
    assert floating == []

    tart_images = policy["runtimes"]["tart"]["base_images"]
    assert len(tart_images) == 1
    tart_image = tart_images[0]
    assert re.fullmatch(
        r"ghcr\.io/cirruslabs/macos-sequoia-base@sha256:[0-9a-f]{64}",
        tart_image,
    )


def test_public_release_storage_is_verified_before_channel_deployment() -> None:
    workflow = _read(".github/workflows/release.yaml")
    create = _job_block(workflow, "create-release")
    candidate = _job_block(workflow, "verify-release-candidate")
    deploy = _job_block(workflow, "deploy-release-channel")
    public = _job_block(workflow, "verify-release-downloads")
    candidate_proof = _read("build_system/scripts/release/prove-candidate-installer.sh")

    assert "build_system/scripts/release/publish-immutable-release-assets.sh" in create
    assert "gh release create" not in create
    assert "--draft" not in create
    assert "needs: [create-release, assemble-release-channel]" in candidate
    assert "binary-channel-preview" in candidate
    assert "https://capsem.org/install.sh" in candidate_proof
    assert "CAPSEM_MANIFEST_URL" in candidate_proof
    assert "github.com/$GITHUB_REPOSITORY/releases/download/$RELEASE_TAG/" in candidate
    assert "build_system/scripts/release/release-package-contract.py verify-storage" in candidate
    assert "build_system/scripts/release/prove-candidate-installer.sh" in candidate
    assert "needs: [verify-release-candidate]" in deploy
    assert "needs: [deploy-release-channel]" in public


def test_assembly_recovery_reuses_qualified_artifacts_and_keeps_public_proof() -> None:
    workflow = _read(".github/workflows/release-publication-recovery.yaml")
    recover = _job_block(workflow, "recover-release-channel")
    deploy = _job_block(workflow, "deploy-release-channel")
    public = _job_block(workflow, "verify-release-downloads")
    candidate_proof = _read("build_system/scripts/release/prove-candidate-installer.sh")

    assert "workflow_dispatch:" in workflow
    assert "group: capsem-release-${{ inputs.channel }}" in workflow
    assert "--failed-job assemble-release-channel" in recover
    assert "binary-channel-candidate" in recover
    assert "run-id: ${{ inputs.failed_run_id }}" in recover
    assert "build_system/scripts/release/build-complete-release-channel.py" in recover
    assert "CAPSEM_MANIFEST_URL" in candidate_proof
    assert "build_system/scripts/release/publish-immutable-release-assets.sh" in recover
    assert "binary-channel-preview" in recover
    assert "binary-channel-before" in recover
    assert "release-binaries" not in workflow
    assert "qualify-binaries" not in workflow

    assert "needs: [recover-release-channel]" in deploy
    assert "uses: ./.github/workflows/release-channel.yaml" in deploy
    assert "source_commit: ${{ github.sha }}" in deploy

    assert "needs: [deploy-release-channel]" in public
    assert "build_system/scripts/release/verify-channel-downloads.py" in public
    assert "build_system/scripts/release/check-public-binary-release.py" in public
    assert "Enable KVM for live public-install VM proof" not in public
    assert "build_system/scripts/build/prove-live-public-install.sh" in public
    live_proof = _read("build_system/scripts/build/prove-live-public-install.sh")
    assert "CAPSEM_LIVE_PUBLIC_INSTALL_SHELL_OK" in live_proof


def test_deployment_recovery_reuses_verified_site_without_rebuilding_or_vm_tests() -> None:
    import yaml

    workflow = yaml.safe_load(_read(".github/workflows/release-publication-recovery.yaml"))
    jobs = workflow["jobs"]
    assert jobs["recover-release-channel"]["if"] == "${{ !inputs.deployment_only }}"
    deploy = jobs["deploy-qualified-channel"]
    assert deploy["if"] == "${{ inputs.deployment_only }}"
    assert deploy["uses"] == "./.github/workflows/release-channel.yaml"
    assert deploy["with"] == {
        "channel": "${{ inputs.channel }}",
        "dist_artifact": "binary-channel-preview",
        "artifact_run_id": "${{ inputs.failed_run_id }}",
        "source_commit": "${{ inputs.source_commit }}",
    }
    assert "steps" not in deploy
    # Both ways to republish first prove no newer release would be undone.
    assert deploy["needs"] == ["require-latest-candidate"]
    assert jobs["recover-release-channel"]["needs"] == ["require-latest-candidate"]
    guard = _job_block(
        _read(".github/workflows/release-publication-recovery.yaml"), "require-latest-candidate"
    )
    assert "build_system/scripts/release/fetch-channel-source-manifest.py" in guard
    assert "build_system/scripts/release/require-latest-recovery-candidate.sh" in guard
    # Assembly and its expensive post-install proof remain a separate branch.
    assert jobs["deploy-release-channel"]["needs"] == ["recover-release-channel"]
    assert jobs["verify-release-downloads"]["needs"] == ["deploy-release-channel"]
    assert set(jobs) == {
        "recover-release-channel",
        "deploy-release-channel",
        "verify-release-downloads",
        "deploy-qualified-channel",
        "require-latest-candidate",
    }


@pytest.mark.parametrize(
    ("latest", "accepted"),
    [("before", True), ("own", True), ("newer", False), ("", False)],
)
def test_recovery_refuses_to_replace_a_newer_release(
    tmp_path: Path, latest: str, accepted: bool
) -> None:
    """An old failed run must not roll a channel back to its own candidate."""
    candidate = tmp_path / "candidate"
    candidate.mkdir()
    (candidate / "manifest.before.json").write_text("before")
    (candidate / "manifest.json").write_text("own")
    current = tmp_path / "latest.json"
    current.write_text(latest)

    result = subprocess.run(
        [
            "bash",
            "build_system/scripts/release/require-latest-recovery-candidate.sh",
            str(current),
            str(candidate),
        ],
        cwd=PROJECT_ROOT,
        capture_output=True,
        text=True,
        check=False,
    )

    assert (result.returncode == 0) is accepted, result.stderr
    if latest == "newer":
        assert "newer release" in result.stderr
