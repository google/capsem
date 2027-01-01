"""One spelling of "run pytest", and what may not share a machine with what.

Sixteen call sites assembled their own flags and agreed by hand: the same
`--tb=short`, the same four `--ignore` directories, the same
`CAPSEM_REQUIRE_ARTIFACTS=1`. Sixteen copies of an agreement are sixteen
chances for one to differ, with nothing to notice which.

The contention is the part worth testing. In shell it was achieved by
placement -- run after the `wait`, and hope nobody adds a job below. Here it is
declared, and the plan honours it however the steps are written.
"""

from __future__ import annotations

import os
import shlex
import subprocess
from pathlib import Path

import pytest
from capsem_builder.gate import config as gate_config
from capsem_builder.gate import hostclass, kingslanding, pytestsuite
from capsem_builder.gate.context import Context
from helpers.gate import RecordingRunner

PROJECT_ROOT = Path(__file__).resolve().parents[3]
CONFIG = gate_config.load(PROJECT_ROOT)


def _argv(suite) -> list[str]:
    return suite.argv(CONFIG)


# ---------------------------------------------------------------------------
# Contention
# ---------------------------------------------------------------------------


#: Every functional pytest suite the gate composes from this module.
_EVERY_SUITE = (
    pytestsuite.broad,
    pytestsuite.host_snapshot,
    pytestsuite.timing,
    pytestsuite.benchmark,
)


def _claims(suite) -> dict[str, str]:
    return {e.name: "shared" if e.shared else "alone" for e in suite.contends}


def test_host_snapshot_tests_claim_the_one_service() -> None:
    """Production has one service and one service-scoped save/restore lock.
    An xdist worker per service does not reproduce that, and neither does
    another suite's service running beside it."""
    suite = pytestsuite.host_snapshot(CONFIG)

    assert _claims(suite) == {"host_service": "alone", "apple_vz": "alone", "workspace_binaries": "shared"}
    assert not suite.parallel


def test_benchmarks_claim_the_vz_launch_budget() -> None:
    """Two files launching VMs at once measure each other, not Capsem."""
    for suite in (
        pytestsuite.timing(CONFIG),
        pytestsuite.benchmark(CONFIG),
        kingslanding.benchmark_suite(CONFIG),
    ):
        assert _claims(suite) == {"apple_vz": "alone", "workspace_binaries": "shared"}
        assert not suite.parallel


def test_suites_that_need_answers_not_quiet_share_the_machine() -> None:
    """VM suites overlap only through shared claims; the four-VM xdist fleet
    still excludes any other fleet, and no suite may rebuild binaries."""
    for suite in (
        kingslanding.suite(CONFIG, benchmark=False),
        kingslanding.greyjoy_suite(CONFIG),
    ):
        assert _claims(suite) == {"apple_vz": "shared", "workspace_binaries": "shared"}
    for fleet in (pytestsuite.broad(CONFIG), kingslanding.deadline_suite(CONFIG)):
        assert _claims(fleet) == {
            "apple_vz": "shared", "workspace_binaries": "shared", "vm_fleet": "alone",
        }
    # With its measurement files, the whole suite needs the machine alone.
    assert _claims(kingslanding.suite(CONFIG))["apple_vz"] == "alone"


def test_every_pytest_step_namespaces_the_leak_ledger() -> None:
    """Concurrent suites shared tests/leak-report.log: each erased the other's
    attribution at session start and could fail on the other's services."""
    suites = (
        *_EVERY_SUITE,
        kingslanding.greyjoy_suite,
        kingslanding.benchmark_suite,
        kingslanding.deadline_suite,
    )
    variable = CONFIG.suites.pytest.run_id_variable
    labels = {build(CONFIG).environment(CONFIG)[variable] for build in suites}
    labels.add(kingslanding.suite(CONFIG).environment(CONFIG)[variable])
    assert len(labels) == len(suites) + 1


def test_timing_rail_owns_the_route_health_probe_once() -> None:
    """A focused wrapper must not make one noisy measurement count twice."""
    route_owners = tuple(path for path in CONFIG.suites.pytest.serial_paths if "route_" in path)

    assert route_owners == ("tests/ironbank/test_route_health.py",)
    wrapper = PROJECT_ROOT / "tests/ironbank/test_route_latency.py"
    assert "def test_" not in wrapper.read_text(encoding="utf-8")


def test_the_broad_suite_claims_the_binaries_it_runs_against() -> None:
    """`cargo build --workspace` atomically replaces the codesigned binaries a
    concurrent VM test is using, so anything that rebuilds must not overlap."""
    suite = pytestsuite.broad(CONFIG)

    # Shared: readers of the binaries overlap, and any build holds it alone.
    assert _claims(suite)["workspace_binaries"] == "shared"


def test_every_exclusive_a_suite_claims_is_declared() -> None:
    """A step that invents its own contends with nothing."""
    for build in (*_EVERY_SUITE, kingslanding.suite, kingslanding.greyjoy_suite):
        for exclusive in build(CONFIG).contends:
            assert CONFIG.exclusive(exclusive.name).name == exclusive.name
            assert exclusive in (CONFIG.exclusive(exclusive.name), CONFIG.shared(exclusive.name))


# ---------------------------------------------------------------------------
# What each invocation actually is
# ---------------------------------------------------------------------------


def test_the_broad_suite_runs_four_at_a_time_by_file() -> None:
    """`--dist=loadfile` keeps per-file fixtures on one worker, which matters
    when the fixtures build VMs."""
    argv = _argv(pytestsuite.broad(CONFIG))

    assert "-n" in argv
    assert "--dist=loadfile" in argv
    assert pytestsuite.broad(CONFIG).as_step(CONFIG).concurrency == (
        CONFIG.suites.pytest.parallel_workers
    )


def test_startup_deadlines_wait_side_by_side_and_run_once() -> None:
    """Each waits out a real startup of minutes, on a service of its own. One
    after another they were fifty-three minutes of every pull request. They
    are one file, so `loadfile` would put them all on one worker."""
    deadlines = kingslanding.deadline_suite(CONFIG)
    argv = _argv(deadlines)

    assert argv[argv.index("-n") + 1] == str(CONFIG.suites.pytest.parallel_workers)
    assert f"--dist={CONFIG.functional.kingslanding.deadline_distribution}" in argv
    assert CONFIG.functional.kingslanding.deadline_distribution != "loadfile"
    assert deadlines.as_step(CONFIG).concurrency == CONFIG.suites.pytest.parallel_workers
    for benchmark in (True, False):
        rest = _argv(kingslanding.suite(CONFIG, benchmark=benchmark))
        for path in deadlines.paths:
            assert (PROJECT_ROOT / path).is_file()
            assert f"--ignore={path}" in rest


def test_the_citadel_uses_the_configured_source_parallelism() -> None:
    """Source-only guards are independent by file and should not spend the
    fast lane on one Python process while the host has idle cores."""
    suite = pytestsuite.citadel(CONFIG)
    argv = _argv(suite)

    assert suite.parallel
    assert argv[argv.index("-n") + 1] == str(CONFIG.suites.pytest.parallel_workers)
    assert f"--dist={CONFIG.suites.pytest.parallel_distribution}" in argv
    assert suite.as_step(CONFIG).concurrency == CONFIG.suites.pytest.parallel_workers


def test_the_broad_suite_skips_what_rebuilds_the_binaries_under_it() -> None:
    """`capsem-recipes` invokes `cargo build --workspace` from inside pytest,
    which replaces the binaries the concurrent VM tests are running."""
    argv = _argv(pytestsuite.broad(CONFIG))

    assert "--ignore=tests/capsem-recipes" in argv
    assert "--ignore=tests/capsem_install" in argv


def test_the_serial_snapshot_files_are_excluded_from_the_parallel_run() -> None:
    """Otherwise they run twice, once in the way that does not reproduce
    production."""
    broad = _argv(pytestsuite.broad(CONFIG))

    for path in CONFIG.suites.pytest.host_snapshot_serial:
        assert f"--ignore={path}" in broad


def test_the_snapshot_suite_runs_exactly_those_files() -> None:
    argv = _argv(pytestsuite.host_snapshot(CONFIG))

    for path in CONFIG.suites.pytest.host_snapshot_serial:
        assert path in argv


def test_every_suite_fails_closed_without_artifacts() -> None:
    """Before collection, rather than passing vacuously against a tree whose
    assets were never built."""
    variable = CONFIG.suites.pytest.require_artifacts

    for build in (pytestsuite.broad, pytestsuite.host_snapshot, pytestsuite.timing):
        assert build(CONFIG).environment(CONFIG)[variable] == "1"


def test_vm_suites_do_not_bypass_the_manifest_content_selector() -> None:
    """Every VM fixture runs in a subprocess with CAPSEM_ASSETS_DIR. A
    module-level checkout literal silently opts that
    fixture out and makes the suite boot the stale canonical tree."""
    roots = (
        "capsem-bootstrap",
        "capsem-e2e",

        "capsem-security",
        "capsem-service",
        "ironbank",
    )
    forbidden = (
        'ASSETS_DIR = PROJECT_ROOT / "cache" / "target" / "assets"',
    )
    offenders = [
        f"{path.relative_to(PROJECT_ROOT)}: {needle}"
        for root in roots
        for path in (PROJECT_ROOT / "tests" / root).rglob("*.py")
        for needle in forbidden
        if needle in path.read_text(encoding="utf-8")
    ]

    assert not offenders, "VM suites bypass the selected manifest input:\n  " + "\n  ".join(
        offenders
    )


def test_only_the_broad_suite_measures_coverage() -> None:
    """Four suites all writing one Python Codecov XML would each overwrite the
    last, and the file would report whichever finished last."""
    measured = [build for build in _EVERY_SUITE if build(CONFIG).coverage]

    assert measured == [pytestsuite.broad]


def test_a_broad_run_after_the_source_proof_skips_the_contracts_already_proved() -> None:
    """The source-contract cohort proves them once; the broad VM run must not
    re-prove a constant inside the slowest part of the gate."""
    argv = _argv(pytestsuite.broad(CONFIG, source_contracts_proved=True))

    for path in CONFIG.suites.source_contract:
        assert f"--ignore={path}" in argv
    for pattern in CONFIG.modules.contract_globs:
        assert f"--ignore-glob={pattern}" in argv


def test_the_timing_suite_leaves_the_recorded_baseline_to_its_own_step() -> None:
    """It is the one whose numbers get published, so it runs by itself."""
    timing = _argv(pytestsuite.timing(CONFIG))
    baseline = _argv(pytestsuite.benchmark(CONFIG))

    assert CONFIG.suites.pytest.benchmark_deselect in timing
    assert CONFIG.suites.pytest.benchmark_baseline in baseline


def _host_class_reaching_pytest(suite) -> str:
    """Run the step's action against a recording runner and read the env the
    pytest child is actually handed."""
    runner = RecordingRunner(PROJECT_ROOT)
    for action in suite.as_step(CONFIG).actions:
        action.perform(Context(runner, CONFIG))
    (command,) = runner.commands
    return command.env[CONFIG.benchmark_regression.host_class_variable]


def test_a_hosted_runner_tells_the_timing_suites_they_are_hosted(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The ratchet's evidence is scoped by host class, and pytest cannot learn
    its host from ambient release variables: tests/conftest.py strips those, and
    `CAPSEM_RELEASE_BIN_DIR` set by a workflow was never seen inside a test. The
    gate decides, from the config-owned runner signal, and says so explicitly."""
    for name, value in CONFIG.benchmark_regression.hosted_environment.items():
        monkeypatch.setenv(name, value)

    for suite in (
        pytestsuite.timing(CONFIG),
        pytestsuite.benchmark(CONFIG),
        kingslanding.benchmark_suite(CONFIG),
    ):
        assert _host_class_reaching_pytest(suite) == hostclass.HostClass.HOSTED


def test_the_build_box_tells_the_timing_suites_they_are_local(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    for name in CONFIG.benchmark_regression.hosted_environment:
        monkeypatch.delenv(name, raising=False)

    assert _host_class_reaching_pytest(pytestsuite.timing(CONFIG)) == (
        hostclass.HostClass.LOCAL
    )


def test_a_near_miss_runner_signal_is_not_hosted(monkeypatch: pytest.MonkeyPatch) -> None:
    """A self-hosted runner is our own hardware; only the exact signal counts."""
    for name in CONFIG.benchmark_regression.hosted_environment:
        monkeypatch.setenv(name, "self-hosted")

    assert hostclass.of(CONFIG) is hostclass.HostClass.LOCAL


def test_an_explicit_host_class_beats_the_ambient_one(monkeypatch: pytest.MonkeyPatch) -> None:
    """The child is told; an inherited value from an outer shell cannot leak in."""
    for name in CONFIG.benchmark_regression.hosted_environment:
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv(CONFIG.benchmark_regression.host_class_variable, "hosted")

    assert _host_class_reaching_pytest(pytestsuite.timing(CONFIG)) == (
        hostclass.HostClass.LOCAL
    )


def test_a_timing_suite_does_not_stop_at_the_first_failure() -> None:
    """One slow probe should not hide the other five."""
    budget = CONFIG.suites.pytest.stop_at_first
    assert budget not in _argv(pytestsuite.timing(CONFIG))
    assert budget in _argv(pytestsuite.broad(CONFIG))


def test_collection_is_cache_contained_strict_and_artifact_independent() -> None:
    """Collection keeps the typed pytest cache, without VM or built-output dependencies."""
    collection = pytestsuite.collection(CONFIG)
    rendered = " ".join(collection.render())

    assert (
        "uv run --project build_system --frozen python -m pytest "
        "-c build_system/pyproject.toml --rootdir . tests/ build_system/tests/"
    ) in rendered
    for flag in (
        "--collect-only",
        "-qq",
        "--strict-config",
        "--strict-markers",
    ):
        assert flag in rendered
    assert "-p no:cacheprovider" not in rendered
    assert CONFIG.suites.pytest.require_artifacts not in rendered
    assert "--cov" not in rendered
    assert "-n" not in rendered


def test_collection_uses_one_locked_project_for_both_roots() -> None:
    collection = pytestsuite.collection(CONFIG)
    rendered = " ".join(collection.render())

    assert rendered.count("python -m pytest") == 1
    assert "tests/ build_system/tests/" in rendered
    for flag in CONFIG.suites.pytest.collection_flags:
        assert flag in rendered
    assert CONFIG.suites.pytest.require_artifacts not in rendered
    assert "--cov" not in rendered
    assert "-n" not in rendered


@pytest.mark.parametrize("suffix", ["", "/"])
def test_collection_distinguishes_descendants_from_root_prefixes(suffix: str) -> None:
    data = CONFIG.model_dump()
    data["root"] = CONFIG.root
    data["suites"]["pytest"].update(root=f"tests{suffix}", build_system_root=f"build_system/tests{suffix}")
    descendants = ("tests/test_owned.py", "build_system/tests/test_owned.py")
    siblings = ("tests_extra/test_contract.py", "build_system/tests_extra/test_contract.py")
    data["suites"]["source_contract"] = (*descendants, *siblings, "external/test_contract.py")
    config = gate_config.GateConfig.model_validate(data)

    argv = shlex.split(" ".join(pytestsuite.collection(config).render()))

    assert all(path in argv for path in (*siblings, "external/test_contract.py"))
    assert all(path not in argv for path in descendants)


def test_every_serial_node_has_a_non_broad_execution_rail() -> None:
    """Broad excludes ``serial``; every such node needs another owner."""
    settings = CONFIG.suites.pytest
    result = subprocess.run(
        [
            "uv",
            "run",
            "--project",
            settings.build_system_project,
            "--frozen",
            "python",
            "-m",
            "pytest",
            "-c",
            f"{settings.build_system_project}/pyproject.toml",
            settings.root,
            *settings.collection_flags,
            "-q",
            "-m",
            "serial",
        ],
        cwd=PROJECT_ROOT,
        capture_output=True,
        text=True,
        check=False,
        # Collection reads source, not artifacts, so it must not demand them.
        # The autouse fixture strips `CAPSEM_RELEASE_*` from this process so a
        # unit test cannot mistake itself for a release -- and the child then
        # inherits an environment that still says artifacts are required while
        # no longer saying which lane is running. It concluded it was a local
        # build and asked for `cache/target/build/linux-agent`, which a pulled lane
        # correctly does not have, fifteen minutes into a release gate.
        env={k: v for k, v in os.environ.items() if k != "CAPSEM_REQUIRE_ARTIFACTS"},
    )
    # Reported rather than raised bare. `check=True` throws the child's stderr
    # away, so a collection failure in a release lane said only that a command
    # exited non-zero -- after fourteen minutes, on a machine nobody can attach
    # to, with the reason in the output it had just discarded.
    assert result.returncode == 0, (
        f"collecting serial nodes failed ({result.returncode}):\n"
        f"stdout:\n{result.stdout[-2000:]}\nstderr:\n{result.stderr[-2000:]}"
    )
    node_paths = {
        line.split("::", 1)[0].split(": ", 1)[0]
        for line in result.stdout.splitlines()
        if line.startswith(settings.root)
    }
    release_contracts = {
        str(path.relative_to(PROJECT_ROOT))
        for pattern in CONFIG.modules.contract_globs
        for path in PROJECT_ROOT.glob(pattern)
    }
    file_owners = {
        *CONFIG.suites.source_contract,
        *CONFIG.modules.build_chain_artifact_tests,
        *release_contracts,
    }
    directory_owners = (
        *settings.serial_paths,
        *CONFIG.modules.release_suites,
        CONFIG.install.suite.path,
        *(part for part in CONFIG.candidate.recipe_suite if part.startswith(settings.root)),
    )
    unowned = sorted(
        path
        for path in node_paths
        if path not in file_owners
        and not any(
            path == owner.rstrip("/") or path.startswith(owner.rstrip("/") + "/")
            for owner in directory_owners
        )
    )

    assert not unowned, (
        "serial nodes are excluded from the broad suite and have no configured "
        f"execution rail: {unowned}"
    )


def test_every_suite_is_labelled_by_what_it_proves() -> None:
    """The label is what the run log and the timing report show, so
    `pytest` four times would make the summary useless."""
    labels = {build(CONFIG).label for build in _EVERY_SUITE}

    assert len(labels) == len(_EVERY_SUITE)
    assert all(label.startswith("pytest.") and label.count(".") == 1 for label in labels)
