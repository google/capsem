"""One spelling of "run pytest", used sixteen times.

`_test-candidate-run` invoked pytest eleven times and `smoke` five more, each
assembling its own flags. They agreed by hand: the same `--tb=short`, the same
`--maxfail` budget, the same four `--ignore` directories, the same
`CAPSEM_REQUIRE_ARTIFACTS=1`, spelled out again each time. Sixteen copies of an
agreement is sixteen opportunities for one of them to be slightly different,
and no way to notice which.

The interesting part is what *cannot* share a machine, and each case has a
specific reason recorded beside it in `[execution.exclusives]`:

  host snapshot tests    production has one service and one service-scoped
                         save/restore lock; an xdist worker per service does
                         not reproduce that

  benchmarks             two files launching VMs at once measure each other
                         rather than Capsem

In shell those were achieved by placement -- run after the `wait`, and hope
nobody adds a job below. Here they are declared, and the plan will not overlap
them whatever order the steps are written in.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import PurePosixPath

from . import hostclass
from .actions import Run
from .config import GateConfig
from .execution import Kind, Needs, Speed, Step, step
from .harnessschema import Exclusive
from .pythonenv import pytest


class CoverageMode(StrEnum):
    """How one pytest cohort participates in a composed coverage proof."""

    NONE = "none"
    SINGLE = "single"
    SEED = "seed"
    APPEND = "append"
    FINISH = "finish"

    def __bool__(self) -> bool:
        return self is not CoverageMode.NONE


@dataclass(frozen=True)
class Suite:
    """One pytest invocation, described rather than spelled out."""

    label: str
    paths: tuple[str, ...] = ()
    markers: str = ""
    ignores: tuple[str, ...] = ()
    ignore_globs: tuple[str, ...] = ()
    deselect: str = ""
    deselect_nodes: tuple[str, ...] = ()
    parallel: bool = False
    workers: int | None = None
    #: How xdist shares the tests out, when not by file.
    distribution: str = ""
    coverage: CoverageMode = CoverageMode.NONE
    stop_at_first_failure: bool = True
    assets_dir: str = ""
    project: str = ""
    require_artifacts: bool = True
    contends: tuple[Exclusive, ...] = field(default_factory=tuple)
    #: Further variables the suite reads, such as the image it qualifies.
    variables: tuple[tuple[str, str], ...] = ()

    def argv(self, config: GateConfig) -> list[str]:
        settings = config.suites.pytest
        project = self.project or settings.build_system_project
        if project != settings.build_system_project:
            raise ValueError(f"unknown Python test project {project!r}")
        argv = pytest(config, *self.paths, *settings.base_flags)

        if self.stop_at_first_failure:
            argv.append(settings.stop_at_first)
        if self.parallel:
            argv += [
                "-n",
                str(self.workers or settings.parallel_workers),
                f"--dist={self.distribution or settings.parallel_distribution}",
            ]
        coverage_flags = {
            CoverageMode.NONE: (),
            CoverageMode.SINGLE: settings.coverage_flags,
            CoverageMode.SEED: settings.coverage_seed_flags,
            CoverageMode.APPEND: settings.coverage_append_flags,
            CoverageMode.FINISH: settings.coverage_finish_flags,
        }
        argv += coverage_flags[self.coverage]
        if self.markers:
            argv += ["-m", self.markers]
        if self.deselect:
            argv += ["-k", self.deselect]
        argv += [f"--deselect={node}" for node in self.deselect_nodes]

        argv += [f"--ignore={path}" for path in self.ignores]
        argv += [f"--ignore-glob={pattern}" for pattern in self.ignore_globs]
        return argv

    def environment(self, config: GateConfig) -> dict[str, str]:
        settings = config.suites.pytest
        env: dict[str, str] = {}
        if self.require_artifacts:
            # Fails closed before collection, rather than passing vacuously
            # against a tree whose assets were never built.
            env[settings.require_artifacts] = "1"
        env[settings.run_id_variable] = self.label
        if self.assets_dir:
            env.update(config.environment.content(assets=self.assets_dir))
        env.update(self.variables)
        env[config.benchmark_regression.host_class_variable] = hostclass.of(config).value
        return env

    def as_step(self, config: GateConfig) -> Step:
        return step(
            self.label,
            Run(self.argv(config), env=self.environment(config)),
            contends=self.contends,
            kind=Kind.UNIT_TEST,
            needs=frozenset({Needs.DISK}),
            speed=Speed.SLOW,
            concurrency=((self.workers or config.suites.pytest.parallel_workers) if self.parallel else 1),
        )


def citadel(config: GateConfig) -> Suite:
    """The guards recording architectural mistakes that must not be repeated.

    In the fast phase rather than the broad suite. Every one reads source and
    asserts on it -- no artifact, no VM, no daemon -- so `require_artifacts` is
    off and the whole suite answers in seconds.

    It was reached only through the broad suite's `root`, which carries
    `require_artifacts` and runs after the whole asset build. That meant a
    guard whose own docstring says it exists to "fail before a hidden route
    cache, direct SQLite open, or compatibility fallback can ship green"
    reported the violation once the VMs were already up.

    `stop_at_first_failure` is off deliberately: these are independent guards
    over unrelated boundaries, and knowing all of what regressed is worth more
    than saving a second.
    """
    return Suite(
        label="citadel",
        paths=(config.suites.pytest.citadel,),
        parallel=True,
        stop_at_first_failure=False,
        require_artifacts=False,
    )


def collection(config: GateConfig) -> Step:
    """Strictly collect Python roots and external source-contract files."""
    settings = config.suites.pytest
    roots = (settings.root, settings.build_system_root)
    return step(
        "pytest.collection",
        Run(
            pytest(
                config,
                settings.root,
                settings.build_system_root,
                *(path for path in config.suites.source_contract if not any(PurePosixPath(path).is_relative_to(root) for root in roots)),
                *settings.collection_flags,
            )
        ),
        kind=Kind.STATIC_TEST,
        speed=Speed.FAST,
    )


# ---------------------------------------------------------------------------
# The suites the functional module is made of
# ---------------------------------------------------------------------------


def broad(config: GateConfig, *, source_contracts_proved: bool = False) -> Suite:
    """Everything that can share a machine, four VMs at a time.

    The dogfooding canary. `--dist=loadfile` keeps per-file fixtures on one
    worker, which matters because the fixtures build VMs.
    """
    settings = config.suites.pytest
    proven_paths = config.suites.source_contract if source_contracts_proved else ()
    proven_globs = config.modules.contract_globs if source_contracts_proved else ()
    return Suite(
        label="pytest.broad",
        paths=(settings.root,),
        markers="not serial",
        ignores=(*settings.host_snapshot_serial, *settings.broad_ignores, *proven_paths),
        ignore_globs=proven_globs,
        deselect_nodes=settings.inspect_live,
        parallel=True,
        coverage=(CoverageMode.FINISH if source_contracts_proved else CoverageMode.SINGLE),
        contends=fleet(config),
    )


def inspect_live(config: GateConfig) -> Suite:
    """Installed Inspect consumers run apart from the broad VM fleet."""
    settings = config.suites.pytest
    return Suite(
        label="pytest.inspect",
        paths=settings.inspect_live,
        parallel=True,
        workers=settings.inspect_workers,
        contends=fleet(config),
    )


def host_snapshot(config: GateConfig) -> Suite:
    """The suites that need to be the only service on the machine."""
    settings = config.suites.pytest
    return Suite(
        label="pytest.host-snapshot",
        paths=settings.host_snapshot_serial,
        markers="not serial",
        contends=(config.exclusive("host_service"), *measuring(config)),
    )


def timing(config: GateConfig) -> Suite:
    """Timing probes, alone, so their numbers mean something."""
    settings = config.suites.pytest
    return Suite(
        label="pytest.timing",
        paths=settings.serial_paths,
        markers="serial",
        deselect=settings.benchmark_deselect,
        stop_at_first_failure=False,
        contends=measuring(config),
    )


def benchmark(config: GateConfig) -> Suite:
    """The recorded baseline, which is the whole point of running alone."""
    settings = config.suites.pytest
    return Suite(
        label="pytest.benchmark",
        paths=(settings.benchmark_baseline,),
        stop_at_first_failure=False,
        contends=measuring(config),
    )


def fleet(config: GateConfig) -> tuple[Exclusive, ...]:
    """Four VMs at a time: beside other VM suites, never beside the other fleet."""
    return (
        config.shared("workspace_binaries"),
        config.shared("apple_vz"),
        config.exclusive("vm_fleet"),
    )


def measuring(config: GateConfig) -> tuple[Exclusive, ...]:
    """The machine to itself, among VM suites, so the numbers mean something."""
    return (config.shared("workspace_binaries"), config.exclusive("apple_vz"))


def sharing(config: GateConfig) -> tuple[Exclusive, ...]:
    """A VM suite that needs correct answers, not a quiet machine."""
    return (config.shared("workspace_binaries"), config.shared("apple_vz"))
