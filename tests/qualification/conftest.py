"""Fixtures every qualification group shares: the candidate and its session.

A capability group is marked `@pytest.mark.capability(name)` and collected
only for a candidate that declares it, so "not applicable" is a deselection.
Anything that still skips is a required check that did not run, and fails
the qualification (a skip never qualifies an image).
"""

from __future__ import annotations

import os
from pathlib import Path

import pytest
from helpers.constants import DEFAULT_RAM_MB
from helpers.image_session import session_of

from tests.ironbank.kingslanding.test_run import service as runtime_service
from tests.qualification import agent_credentials
from tests.qualification.candidate import Candidate, resolve, selected_capabilities
from tests.qualification.test_agent import model_service

__all__ = ["model_service", "runtime_service"]


def pytest_configure(config):
    from capsem_builder.gate import config as gate_config

    from tests.qualification.native_report import NativeReport

    settings = gate_config.load(Path(__file__).resolve().parents[2])
    destination = os.environ.get(settings.functional.native_images.report_variable)
    if destination:
        config.pluginmanager.register(NativeReport(settings, Path(destination)))


@pytest.fixture
def service(request, candidate):
    """Agent startup shares the model fixture; other images use the runtime."""
    fixture = "model_service" if "agent" in candidate.capabilities else "runtime_service"
    return request.getfixturevalue(fixture)


def pytest_collection_modifyitems(config, items):
    marked = [(item, item.get_closest_marker("capability")) for item in items]
    if not any(marker for _, marker in marked):
        return  # the harness's own unit tests need no candidate
    declared = selected_capabilities()
    kept, dropped = [], []
    for item, marker in marked:
        (dropped if marker and marker.args[0] not in declared else kept).append(item)
    if dropped:
        config.hook.pytest_deselected(items=dropped)
        items[:] = kept


def pytest_sessionfinish(session, exitstatus):
    """A skipped check never qualifies an image; a skip elsewhere is not ours."""
    reporter = session.config.pluginmanager.get_plugin("terminalreporter")
    if reporter is None or exitstatus != 0:
        return
    suite = Path(__file__).resolve().parent
    skipped = [
        report.nodeid
        for report in reporter.stats.get("skipped", ())
        if (session.config.rootpath / report.nodeid.split("::")[0]).resolve().is_relative_to(suite)
    ]
    if skipped:
        reporter.write_line(f"image qualification checks were skipped: {', '.join(skipped)}")
        session.exitstatus = pytest.ExitCode.TESTS_FAILED


@pytest.fixture(scope="session")
def candidate() -> Candidate:
    return resolve()


@pytest.fixture
def session(service, candidate, tmp_path):
    """A detached session of the candidate, as a user's create makes one."""
    with session_of(
        service,
        tmp_path / "registry",
        "qualify",
        layout=candidate.layout,
        image_name=candidate.name,
        # Match the existing official GUI sandbox proof's 4 GiB VM. The
        # image's 2 GiB minimum applies to its workload, after runtime reserve.
        ram_mb=4096 if "surface" in candidate.capabilities else DEFAULT_RAM_MB,
        env=agent_credentials.environment(candidate.expect)
        if "agent" in candidate.capabilities
        else None,
    ) as vm_id:
        if "agent" in candidate.capabilities:
            agent_credentials.prepare(service.client(), vm_id, candidate.expect)
        yield vm_id
