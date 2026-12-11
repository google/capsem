"""Host-side route latency/contention benchmark.

This is the release benchmark sibling of the Ironbank route-latency gate. It
uses the same black-box public route stimulus, then archives the exact numbers
so we can compare the disk-backed DB handle baseline against the upcoming
DB-owned memory/disk implementation.
"""

from __future__ import annotations

import json
import re
import time
from pathlib import Path

import pytest
from helpers.benchmark_output import benchmark_output_dir
from helpers.route_health_budget import (
    CPU_ACCOUNTING_SLACK_S,
    concurrent_stats_budget,
)

from tests.ironbank.test_route_health import (
    route_timing_summary,
    run_concurrent_route_read_write_benchmark,
)

pytestmark = [pytest.mark.serial, pytest.mark.benchmark]

PROJECT_ROOT = Path(__file__).parent.parent.parent


def _project_version() -> str:
    cargo = PROJECT_ROOT / "Cargo.toml"
    match = re.search(r'^version\s*=\s*"([^"]+)"', cargo.read_text(), re.MULTILINE)
    return match.group(1) if match else "unknown"


def _save_benchmark(category: str, data: dict) -> Path:
    version = _project_version()
    out_dir = benchmark_output_dir(PROJECT_ROOT, category)
    out_path = out_dir / f"data_{version}.json"
    out_path.write_text(json.dumps(data, indent=2) + "\n")
    print(f"{category} benchmark saved to {out_path}")
    return out_path


def _assert_route_contention_benchmark_budget(summary: dict, gates: dict) -> None:
    assert summary["p95_ms"] <= gates["p95_ms_max"]
    assert summary["p99_ms"] <= gates["p99_ms_max"]
    assert summary["service_cpu_s"] <= (gates["service_cpu_s_max"] + CPU_ACCOUNTING_SLACK_S)
    assert summary["gateway_cpu_s"] <= (gates["gateway_cpu_s_max"] + CPU_ACCOUNTING_SLACK_S)


def test_route_read_write_contention_benchmark() -> None:
    """Archive `/stats` route latency while policy mutation writes are active."""

    result = run_concurrent_route_read_write_benchmark(samples=160, mutation_repeats=8)
    summary = route_timing_summary(result.timing)
    actions = [row["action"] for row in result.writer_results]
    budget = concurrent_stats_budget()
    data = {
        "version": "0.3.0",
        "timestamp": time.time(),
        "scenario": "gateway_stats_reads_during_environment_revision_writes",
        "reader": {
            "route": "/stats",
            "transport": "authenticated_gateway_tcp",
            "summary": summary,
        },
        "writer": {
            "route": "/environments/{id}/changes",
            "transport": "authenticated_gateway_tcp",
            "writes": len(actions),
            "writes_completed_during_reads": result.writes_completed_during_reads,
            "actions": actions,
            "unique_actions": sorted(set(actions)),
            "final_default_action": result.final_default_action,
            "final_revision_id": result.final_revision_id,
        },
        "gates": {
            "p95_ms_max": budget.p95_ms,
            # Keep max_ms in the artifact for visibility, but gate release
            # health on p99 so one Linux scheduler stall does not hide the
            # actual route and DB contention signal.
            "p99_ms_max": budget.p99_ms,
            # IronBank runs this exact 160-read/24-write workload and budget so
            # the release gate and archived benchmark cannot drift apart.
            # Leave one Linux process CPU tick of accounting slack.
            "service_cpu_s_max": budget.cpu_s,
            "gateway_cpu_s_max": budget.cpu_s,
        },
    }

    assert actions == ["allow", "ask", "block"] * 8
    assert result.writes_completed_during_reads > 0
    assert result.final_default_action == actions[-1]
    assert result.final_revision_id == result.writer_results[-1]["revision_id"]
    assert summary["samples"] == 160
    _assert_route_contention_benchmark_budget(summary, data["gates"])

    path = _save_benchmark("route-latency", data)
    reloaded = json.loads(path.read_text())
    assert reloaded == data
