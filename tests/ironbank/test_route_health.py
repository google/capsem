"""Ironbank route health gates for Capsem control surfaces.

These tests are intentionally black-box. They start the real service and gateway
processes, call the authenticated gateway routes the UI/TUI depend on, and fail when a route
quietly regresses into CPU-bound work such as hashing VM assets on a poll path.

Anonymous service-only latency is retired. All measured control requests cross
actual owned gateway authentication/forwarding; downstream service and gateway
CPU remain separately sampled.
"""

from __future__ import annotations

import contextlib
import json
import statistics
import threading
import time
import uuid
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from decimal import Decimal
from pathlib import Path
from typing import Any

import psutil
import pytest
from capsem_builder.crypto import xxh3_128
from helpers.constants import (
    DEFAULT_CPUS,
    DEFAULT_RAM_MB,
    EXEC_READY_TIMEOUT,
    EXEC_TIMEOUT_SECS,
    HTTP_TIMEOUT,
)
from helpers.gateway import TcpHttpClient
from helpers.http_transport import Transport
from helpers.process_cpu import process_cpu_seconds
from helpers.route_health_budget import (
    HOT_ROUTE_REFERENCE_SAMPLES,
    HOT_ROUTE_WINDOW_SAMPLES,
    HOT_ROUTE_WINDOWS,
    concurrent_stats_budget,
)
from helpers.route_health_budget import (
    assert_hot_route_budget as _assert_hot_route_budget,
)
from helpers.route_health_budget import (
    assert_timing_budget as _assert_timing_budget,
)
from helpers.route_health_budget import (
    scaled_hot_route_budget as _scaled_hot_route_budget,
)
from helpers.service import ServiceInstance, exec_output_text, vm_name, wait_exec_ready
from helpers.service_gateway import ServiceGateway
from helpers.spans import overlapping_span_count
from helpers.warm_suspend import AVAILABLE as WARM_SUSPEND

from tests.ironbank.test_stats_detail_contract import (
    SESSION_ID as SEEDED_SESSION_ID,
)
from tests.ironbank.test_stats_detail_contract import (
    _seed_session_db,
    _write_registry,
)

SEEDED_VM_ID = "33333333-3333-4333-8333-333333333333"
PROJECT_ROOT = Path(__file__).resolve().parents[2]

pytestmark = pytest.mark.integration


@dataclass(frozen=True)
class RouteContract:
    method: str
    path: str
    body: dict[str, Any] | None
    required_keys: set[str] | None
    response_kind: type
    forbidden_keys: set[str] | None = None


@dataclass(frozen=True)
class RouteTiming:
    label: str
    samples_ms: list[float]
    service_cpu_s: float
    gateway_cpu_s: float | None

    @property
    def p50_ms(self) -> float:
        return statistics.median(self.samples_ms)

    @property
    def p95_ms(self) -> float:
        ordered = sorted(self.samples_ms)
        index = min(len(ordered) - 1, round((len(ordered) - 1) * 0.95))
        return ordered[index]

    @property
    def p99_ms(self) -> float:
        ordered = sorted(self.samples_ms)
        index = min(len(ordered) - 1, round((len(ordered) - 1) * 0.99))
        return ordered[index]

    @property
    def max_ms(self) -> float:
        return max(self.samples_ms)


@dataclass(frozen=True)
class ConcurrentRouteWriteBenchmark:
    timing: RouteTiming
    writer_results: list[dict[str, str]]
    writes_in_flight_during_reads: int
    final_default_action: str
    final_revision_id: str


class PersistentJsonClient:
    def __init__(
        self,
        transport: Transport,
        *,
        auth_token: str | None = None,
    ):
        self._transport = transport
        self._auth_token = auth_token

    def get(self, path: str, timeout: int = 20) -> Any:
        return self._request("GET", path, None, timeout=timeout)

    def post(self, path: str, body: dict[str, Any] | None = None, timeout: int = 20) -> Any:
        return self._request("POST", path, body, timeout=timeout)

    def close(self) -> None:
        self._transport.close()

    def _request(
        self,
        method: str,
        path: str,
        body: dict[str, Any] | None,
        *,
        timeout: int,
    ) -> Any:
        payload = None if body is None else json.dumps(body).encode("utf-8")
        headers = {"Content-Type": "application/json", "Connection": "keep-alive"}
        if self._auth_token is not None:
            headers["Authorization"] = f"Bearer {self._auth_token}"
        status, _, raw = self._transport.request(
            method,
            path,
            body=payload,
            headers=headers,
            timeout=timeout,
        )
        assert 200 <= status < 300, (method, path, status, raw[:500])
        if not raw:
            return None
        return json.loads(raw.decode("utf-8"))


def _fast_gateway_client(gateway: ServiceGateway) -> PersistentJsonClient:
    assert gateway.port is not None
    assert gateway.token is not None
    return PersistentJsonClient(
        Transport(host="127.0.0.1", port=gateway.port),
        auth_token=gateway.token,
    )


def _call(client: Any, contract: RouteContract, *, timeout: int = 20) -> Any:
    if contract.method == "GET":
        return client.get(contract.path, timeout=timeout)
    if contract.method == "POST":
        return client.post(contract.path, contract.body, timeout=timeout)
    raise AssertionError(f"unsupported route method in health gate: {contract.method}")


def _assert_contract(client: Any, contract: RouteContract) -> None:
    payload = _call(client, contract)
    assert isinstance(payload, contract.response_kind), (contract.path, payload)
    if contract.required_keys is not None:
        assert contract.required_keys <= set(payload), (contract.path, payload)
    if contract.forbidden_keys is not None:
        assert contract.forbidden_keys.isdisjoint(payload), (contract.path, payload)


def _cpu_seconds(proc: psutil.Process) -> Decimal:
    try:
        return process_cpu_seconds(proc)
    except (OSError, ValueError, psutil.Error) as error:  # pragma: no cover
        raise AssertionError(f"unable to read CPU times for pid {proc.pid}: {error}") from error


def _cpu_delta_seconds(*, after: Decimal, before: Decimal) -> float:
    """Subtract decimal OS-accounting values without binary-float boundary drift."""
    return float(after - before)


def _measure_route(
    label: str,
    call: Callable[[], Any],
    *,
    service_proc: psutil.Process,
    gateway_proc: psutil.Process | None = None,
    samples: int = 64,
) -> RouteTiming:
    for _ in range(2):
        call()
    service_before = _cpu_seconds(service_proc)
    gateway_before = _cpu_seconds(gateway_proc) if gateway_proc is not None else None
    timings: list[float] = []
    for _ in range(samples):
        started = time.perf_counter()
        call()
        timings.append((time.perf_counter() - started) * 1000.0)
    service_after = _cpu_seconds(service_proc)
    gateway_after = _cpu_seconds(gateway_proc) if gateway_proc is not None else None
    return RouteTiming(
        label=label,
        samples_ms=timings,
        service_cpu_s=_cpu_delta_seconds(after=service_after, before=service_before),
        gateway_cpu_s=(
            None
            if gateway_before is None or gateway_after is None
            else _cpu_delta_seconds(after=gateway_after, before=gateway_before)
        ),
    )


def _least_contended_route_window(windows: list[RouteTiming]) -> RouteTiming:
    """Keep the least-contended independent evidence for each measured metric."""
    assert len(windows) == HOT_ROUTE_WINDOWS
    assert len({window.label for window in windows}) == 1
    gateway_cpu = [
        window.gateway_cpu_s for window in windows if window.gateway_cpu_s is not None
    ]
    assert len(gateway_cpu) in (0, HOT_ROUTE_WINDOWS)
    selected = min(
        windows,
        key=lambda window: (window.p99_ms, window.p95_ms, window.p50_ms),
    )
    return RouteTiming(
        label=selected.label,
        samples_ms=selected.samples_ms,
        service_cpu_s=min(window.service_cpu_s for window in windows),
        gateway_cpu_s=(None if not gateway_cpu else min(gateway_cpu)),
    )


def _measure_route_windows(
    label: str,
    call: Callable[[], Any],
    *,
    service_proc: psutil.Process,
    gateway_proc: psutil.Process | None = None,
    samples: int,
) -> RouteTiming:
    return _least_contended_route_window(
        [
            _measure_route(
                label,
                call,
                service_proc=service_proc,
                gateway_proc=gateway_proc,
                samples=samples,
            )
            for _ in range(HOT_ROUTE_WINDOWS)
        ]
    )


def _measure_hot_route(
    label: str,
    call: Callable[[], Any],
    *,
    service_proc: psutil.Process,
    gateway_proc: psutil.Process | None = None,
) -> RouteTiming:
    return _measure_route_windows(
        label,
        call,
        service_proc=service_proc,
        gateway_proc=gateway_proc,
        samples=HOT_ROUTE_WINDOW_SAMPLES,
    )


def _capture_hot_route_budget(
    failures: list[AssertionError],
    timing: RouteTiming,
    *,
    path: str,
    gateway: bool = False,
) -> None:
    """Keep measuring after a breach so one run reports every tight budget."""
    try:
        _assert_hot_route_budget(timing, path=path, gateway=gateway)
    except AssertionError as error:
        failures.append(error)


def _raise_budget_failures(failures: list[AssertionError]) -> None:
    assert not failures, "route timing budgets without required headroom:\n" + "\n".join(
        str(failure) for failure in failures
    )


def _measure_once(
    label: str,
    call: Callable[[], Any],
    *,
    service_proc: psutil.Process,
    gateway_proc: psutil.Process | None = None,
) -> tuple[Any, RouteTiming]:
    service_before = _cpu_seconds(service_proc)
    gateway_before = _cpu_seconds(gateway_proc) if gateway_proc is not None else None
    started = time.perf_counter()
    payload = call()
    elapsed_ms = (time.perf_counter() - started) * 1000.0
    service_after = _cpu_seconds(service_proc)
    gateway_after = _cpu_seconds(gateway_proc) if gateway_proc is not None else None
    return payload, RouteTiming(
        label=label,
        samples_ms=[elapsed_ms],
        service_cpu_s=_cpu_delta_seconds(after=service_after, before=service_before),
        gateway_cpu_s=(
            None
            if gateway_before is None or gateway_after is None
            else _cpu_delta_seconds(after=gateway_after, before=gateway_before)
        ),
    )


def route_timing_summary(timing: RouteTiming) -> dict[str, Any]:
    return {
        "label": timing.label,
        "samples": len(timing.samples_ms),
        "p50_ms": round(timing.p50_ms, 3),
        "p95_ms": round(timing.p95_ms, 3),
        "p99_ms": round(timing.p99_ms, 3),
        "max_ms": round(timing.max_ms, 3),
        "service_cpu_s": round(timing.service_cpu_s, 6),
        "gateway_cpu_s": (None if timing.gateway_cpu_s is None else round(timing.gateway_cpu_s, 6)),
    }


def _hot_route_contracts() -> list[RouteContract]:
    return [
        RouteContract("GET", "/status", None, {"gateway_version", "service", "vm_count", "assets"}, dict),
        RouteContract("GET", "/vms/list", None, {"sandboxes"}, dict),
        RouteContract("GET", "/stats", None, {"global", "sessions"}, dict),
        RouteContract(
            "GET",
            "/assets/status",
            None,
            {"ready", "downloading", "current_arch", "assets", "errors", "manifest"},
            dict,
            {"missing_assets", "invalid_assets"},
        ),
        RouteContract("GET", "/plugins/list", None, {"plugins"}, dict, {"scope"}),
        RouteContract(
            "GET",
            "/plugins/credential_broker/credentials/info",
            None,
            {"plugin_id", "store", "inventory", "grants", "corp_constraints"},
            dict,
            {"scope"},
        ),
        RouteContract("GET", "/security/status", None, {"sessions", "total"}, dict),
        RouteContract("GET", "/security/latest", None, None, list),
        RouteContract("GET", "/enforcement/status", None, {"sessions", "total"}, dict),
        RouteContract("GET", "/enforcement/latest", None, None, list),
        RouteContract("GET", "/detection/status", None, {"sessions", "total"}, dict),
        RouteContract("GET", "/detection/latest", None, None, list),
    ]


def _assert_vm_row(
    listing: dict[str, Any],
    vm_id: str,
    *,
    status: str | None = None,
    persistent: bool | None = None,
) -> dict[str, Any]:
    rows = listing["sandboxes"]
    row = next((candidate for candidate in rows if candidate["id"] == vm_id), None)
    assert row is not None, f"{vm_id} missing from /vms/list: {rows}"
    if status is not None:
        assert row["status"] == status, row
    if persistent is not None:
        assert row["persistent"] is persistent, row
    return row


def _assert_vm_absent(listing: dict[str, Any], vm_id: str) -> None:
    rows = listing["sandboxes"]
    assert vm_id not in {row["id"] for row in rows}, rows


def _assert_uuid_route_id(vm_id: str) -> None:
    parsed = uuid.UUID(vm_id)
    assert str(parsed) == vm_id


def _assert_archived_exec_body(client: Any, vm_id: str, event_id: str) -> None:
    archived = client.get(f"/vms/{vm_id}/bodies/{event_id}", timeout=30)
    assert archived["event_id"] == event_id
    stdout = [body for body in archived["bodies"] if body["direction"] == "stdout"]
    assert len(stdout) == 1, archived
    body = stdout[0]
    assert body["source_table"] == "exec_events"
    assert body["encoding"] == "utf8"
    assert body["content"] == "route-lifecycle-ok"
    assert body["original_bytes"] == body["stored_bytes"] == len(body["content"])
    assert body["truncated"] is False
    assert body["truncated_for_transport"] is False
    assert body["body_hash"] == f"xxh3-128:{xxh3_128(body['content'].encode()):032x}"


def _control_route_contracts() -> list[RouteContract]:
    return [
        RouteContract("GET", "/status", None, {"gateway_version", "service", "vm_count", "assets"}, dict),
        RouteContract("GET", "/version", None, {"version"}, dict),
        RouteContract("GET", "/vms/list", None, {"sandboxes"}, dict),
        RouteContract(
            "POST", "/purge", {}, {"purged", "persistent_purged", "ephemeral_purged"}, dict
        ),
        RouteContract(
            "GET",
            "/assets/status",
            None,
            {"ready", "downloading", "current_arch", "assets", "errors", "manifest"},
            dict,
            {"missing_assets", "invalid_assets"},
        ),
        RouteContract("GET", "/plugins/list", None, {"plugins"}, dict, {"scope"}),
        RouteContract(
            "GET",
            "/plugins/credential_broker/credentials/info",
            None,
            {"plugin_id", "store", "inventory", "grants", "corp_constraints"},
            dict,
            {"scope"},
        ),
        RouteContract("GET", "/settings/info", None, {"tree", "issues"}, dict),
        RouteContract("GET", "/corp/info", None, {"installed", "paths", "source"}, dict),
        RouteContract("GET", "/security/status", None, {"sessions", "total"}, dict),
        RouteContract("GET", "/security/latest", None, None, list),
        RouteContract("GET", "/enforcement/status", None, {"sessions", "total"}, dict),
        RouteContract("GET", "/enforcement/latest", None, None, list),
        RouteContract("GET", "/detection/status", None, {"sessions", "total"}, dict),
        RouteContract("GET", "/detection/latest", None, None, list),
        RouteContract("GET", "/stats", None, {"global", "sessions"}, dict),
    ]


def _seeded_session_route_contracts(session_id: str) -> list[RouteContract]:
    return [
        RouteContract("GET", f"/vms/{session_id}/status", None, {"id", "name", "status"}, dict),
        RouteContract("GET", f"/vms/{session_id}/info", None, {"id", "name", "status"}, dict),
        RouteContract(
            "GET",
            f"/vms/{session_id}/stats/detail",
            None,
            {
                "model_stats",
                "model_events",
                "tool_events",
                "http_events",
                "dns_events",
                "file_events",
                "process_events",
                "audit_events",
                "credential_events",
                "body_blobs",
            },
            dict,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/history?layer=all&limit=50",
            None,
            {"commands", "total"},
            dict,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/history/counts",
            None,
            {"exec_count", "audit_count"},
            dict,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/history/processes",
            None,
            {"processes"},
            dict,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/timeline?layers=net,model,tool,fs,exec&limit=100",
            None,
            {"events"},
            dict,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/security/status",
            None,
            {"total", "by_action", "by_level", "by_event_type"},
            dict,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/security/latest?limit=50",
            None,
            None,
            list,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/detection/status",
            None,
            {"total", "by_action", "by_level", "by_event_type"},
            dict,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/detection/latest?limit=50",
            None,
            None,
            list,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/enforcement/status",
            None,
            {"total", "by_action", "by_level", "by_event_type"},
            dict,
        ),
        RouteContract(
            "GET",
            f"/vms/{session_id}/enforcement/latest?limit=50",
            None,
            None,
            list,
        ),
    ]


def test_control_route_contracts_exist_for_ui_tui_blocking_and_vm_surfaces() -> None:
    service = ServiceInstance()
    try:
        service.start()
        client = service.client()
        for contract in _control_route_contracts():
            _assert_contract(client, contract)
    finally:
        service.stop()


def test_vm_list_table_record_uses_uuid_id_not_display_name_blackbox() -> None:
    service = ServiceInstance()
    client = None
    requested_name = vm_name("ironbank-id-row")
    vm_id: str | None = None
    try:
        service.start()
        client = service.client()
        created = client.post(
            "/vms/create",
            {
                "name": requested_name,
                "ram_mb": DEFAULT_RAM_MB,
                "cpus": DEFAULT_CPUS,
                "persistent": True,
            },
            timeout=90,
        )
        assert created is not None
        vm_id = created["id"]
        assert created["name"] == requested_name
        assert vm_id != requested_name
        _assert_uuid_route_id(vm_id)

        listing = client.get("/vms/list", timeout=30)
        row = _assert_vm_row(listing, vm_id, status="Running", persistent=True)
        assert row["id"] == vm_id
        assert row["name"] == requested_name
        assert row["id"] != row["name"]

        info = client.get(f"/vms/{vm_id}/info", timeout=30)
        assert info["id"] == vm_id
        assert info["name"] == requested_name
    finally:
        if client is not None:
            with contextlib.suppress(Exception):
                client.delete(f"/vms/{vm_id or requested_name}/delete", timeout=60)
        service.stop()


@pytest.mark.serial
def test_hot_control_routes_have_latency_and_cpu_budgets() -> None:
    service = ServiceInstance()
    gateway: ServiceGateway | None = None
    fast_gateway_client: PersistentJsonClient | None = None
    budget_failures: list[AssertionError] = []
    try:
        service.start()
        gateway = ServiceGateway(service)
        gateway.start()
        fast_gateway_client = _fast_gateway_client(gateway)
        assert service.proc is not None
        assert gateway.proc is not None
        service_proc = psutil.Process(service.proc.pid)
        gateway_proc = psutil.Process(gateway.proc.pid)

        hot_gateway_routes = _hot_route_contracts()
        for contract in hot_gateway_routes:
            timing = _measure_hot_route(
                f"gateway {contract.path}",
                lambda c=contract: _assert_contract(fast_gateway_client, c),
                service_proc=service_proc,
                gateway_proc=gateway_proc,
            )
            _capture_hot_route_budget(
                budget_failures,
                timing,
                path=contract.path,
                gateway=True,
            )
        _raise_budget_failures(budget_failures)
    finally:
        if fast_gateway_client is not None:
            fast_gateway_client.close()
        if gateway is not None:
            gateway.stop()
        service.stop()


@pytest.mark.serial
def test_seeded_session_ledger_routes_have_latency_and_cpu_budgets() -> None:
    service = ServiceInstance()
    gateway: ServiceGateway | None = None
    fast_gateway_client: PersistentJsonClient | None = None
    budget_failures: list[AssertionError] = []
    try:
        session_dir = service.tmp_dir / "persistent" / SEEDED_VM_ID
        session_dir.mkdir(parents=True, exist_ok=True)
        _seed_session_db(session_dir / "session.db")
        _write_registry(service.tmp_dir, session_dir)
        registry_path = service.tmp_dir / "persistent_registry.json"
        registry = json.loads(registry_path.read_text())
        registry["vms"][SEEDED_SESSION_ID]["id"] = SEEDED_VM_ID
        registry_path.write_text(json.dumps(registry))

        service.start()
        gateway = ServiceGateway(service)
        gateway.start()
        fast_gateway_client = _fast_gateway_client(gateway)
        assert service.proc is not None
        assert gateway.proc is not None
        service_proc = psutil.Process(service.proc.pid)
        gateway_proc = psutil.Process(gateway.proc.pid)

        for route_contract in _seeded_session_route_contracts(SEEDED_VM_ID):
            timing = _measure_hot_route(
                f"gateway {route_contract.path}",
                lambda c=route_contract, route_client=fast_gateway_client: _assert_contract(
                    route_client,
                    c,
                ),
                service_proc=service_proc,
                gateway_proc=gateway_proc,
            )
            summary = route_timing_summary(timing)
            print("ROUTE_LATENCY_JSON " + json.dumps(summary, sort_keys=True))
            _capture_hot_route_budget(
                budget_failures,
                timing,
                path=route_contract.path,
                gateway=True,
            )
        _raise_budget_failures(budget_failures)
    finally:
        if fast_gateway_client is not None:
            fast_gateway_client.close()
        if gateway is not None:
            gateway.stop()
        service.stop()


def run_concurrent_route_read_write_benchmark(
    *,
    samples: int = 96,
    mutation_repeats: int = 4,
) -> ConcurrentRouteWriteBenchmark:
    service = ServiceInstance(isolated_corp_config=True)
    gateway = ServiceGateway(service)
    fast_gateway_client: PersistentJsonClient | None = None
    writer_client: PersistentJsonClient | None = None
    try:
        service.start()
        gateway.start()
        fast_gateway_client = _fast_gateway_client(gateway)
        writer_client = _fast_gateway_client(gateway)
        assert gateway.proc is not None
        gateway_proc = psutil.Process(gateway.proc.pid)
        assert service.proc is not None
        service_proc = psutil.Process(service.proc.pid)

        def specification(action: str) -> dict[str, Any]:
            return {"name": "route-contention", "mcps": {"permissions": {"local": {"default": action}}}}

        created = writer_client.post("/environments/create", {
            "request_id": str(uuid.uuid4()), "specification": specification("block"),
            "reason": "Create the environment for the route contention benchmark",
        })
        assert created["application"] == "applied", created
        environment_id = created["result"]["environment_id"]
        initial_revision = created["result"]["revision_id"]
        path = f"/environments/{environment_id}"
        writer_started = threading.Event()
        writer_results: list[dict[str, str]] = []
        write_spans: list[tuple[float, float]] = []

        def write_revisions(client: PersistentJsonClient) -> None:
            revision_id = initial_revision
            actions = ("allow", "ask", "block") * mutation_repeats
            for index, action in enumerate(actions):
                request_id = str(uuid.uuid4())
                write_start = time.perf_counter()
                writer_started.set()
                receipt = client.post(path + "/changes", {
                    "request_id": request_id, "base_revision_id": revision_id,
                    "specification": specification(action), "reason": "Review environment MCP policy for the benchmark",
                }, timeout=30)
                assert receipt["application"] == "applied" and receipt["request_id"] == request_id, receipt
                assert receipt["result"]["environment_id"] == environment_id, receipt
                committed = receipt["result"]["revision_id"]
                assert committed != revision_id, receipt
                writer_results.append({"action": action, "request_id": request_id,
                                       "revision_id": committed, "previous_revision_id": revision_id})
                write_spans.append((write_start, time.perf_counter()))
                revision_id = committed
                if index < len(actions) - 1:
                    time.sleep(0.002)

        with ThreadPoolExecutor(max_workers=1) as executor:
            writer = executor.submit(write_revisions, writer_client)
            assert writer_started.wait(timeout=5), "writer route never started"

            read_start = time.perf_counter()
            timing = _measure_route(
                "gateway /stats during environment revision writes",
                lambda: _assert_contract(
                    fast_gateway_client,
                    RouteContract("GET", "/stats", None, {"global", "sessions"}, dict),
                ),
                service_proc=service_proc,
                gateway_proc=gateway_proc,
                samples=samples,
            )
            read_end = time.perf_counter()

            writer.result(timeout=30)

        overlapping_writes = overlapping_span_count(write_spans, read_start, read_end)
        assert overlapping_writes > 0, "no environment revision write was in flight during the stats reads"
        current = fast_gateway_client.get(path + "/info")["document"]
        history = fast_gateway_client.get(path + f"/revisions/list?limit={len(writer_results) + 1}")
        assert history["next_cursor"] is None
        assert len(history["revisions"]) == len(writer_results) + 1
        assert history["revisions"][-1]["environment"]["revision_id"] == initial_revision
        for row, expected in zip(history["revisions"][:-1], reversed(writer_results), strict=True):
            assert row["environment"]["revision_id"] == expected["revision_id"]
            assert row["previous_revision_id"] == expected["previous_revision_id"]
            assert row["request_id"] == expected["request_id"] and row["actor"] == "operator"
        return ConcurrentRouteWriteBenchmark(
            timing=timing,
            writer_results=writer_results,
            writes_in_flight_during_reads=overlapping_writes,
            final_default_action=current["specification"]["mcps"]["permissions"]["local"]["default"],
            final_revision_id=current["identity"]["revision_id"],
        )
    finally:
        if writer_client is not None:
            writer_client.close()
        if fast_gateway_client is not None:
            fast_gateway_client.close()
        gateway.stop()
        service.stop()


@pytest.mark.serial
def test_concurrent_route_reads_while_writes_are_active() -> None:
    """Route reads must stay responsive while public routes write ledgers.

    Both clients cross the owned authenticated gateway. The reader path is
    `/stats`, which reads through the main DB handle. The writer commits approved
    environment revisions through the same host ledger boundary. The public
    history readback verifies every revision and its predecessor.
    """

    # Keep IronBank identical to the archived route-latency benchmark: one
    # black-box workload and one release-blocking budget, not two drifting
    # calibrations for the same public routes.
    result = run_concurrent_route_read_write_benchmark(samples=160, mutation_repeats=8)
    assert len(result.writer_results) == 24
    assert {row["action"] for row in result.writer_results} == {"allow", "ask", "block"}
    assert result.writes_in_flight_during_reads > 0
    # This overlaps 160 `/stats` reads with 24 real policy mutation writes. Gate
    # the tail on p99, matching the route-latency benchmark contract, so one
    # scheduler outlier does not fail a run whose p95 and CPU prove the route
    # stayed projection-backed.
    budget = concurrent_stats_budget()
    _assert_timing_budget(
        result.timing,
        p95_ms=budget.p95_ms,
        p99_ms=budget.p99_ms,
        max_ms=None,
        cpu_s=budget.cpu_s,
    )

    assert result.final_default_action == result.writer_results[-1]["action"]
    assert result.final_revision_id == result.writer_results[-1]["revision_id"]


@pytest.mark.serial
def test_vm_session_lifecycle_routes_have_state_and_latency_budgets() -> None:
    service = ServiceInstance()
    gateway: ServiceGateway | None = None
    source_name = vm_name("ironbank-route-life")
    child_name = vm_name("ironbank-route-child")
    source_id: str | None = None
    child_id: str | None = None
    try:
        service.start()
        gateway = ServiceGateway(service)
        gateway.start()
        assert gateway.token is not None
        operator_client = service.client()
        gateway_client = TcpHttpClient(gateway.base_url, gateway.token)
        assert service.proc is not None
        assert gateway.proc is not None
        service_proc = psutil.Process(service.proc.pid)
        gateway_proc = psutil.Process(gateway.proc.pid)

        create, timing = _measure_once(
            "gateway /vms/create persistent",
            lambda: operator_client.post(
                "/vms/create",
                {
                    "name": source_name,
                    "ram_mb": DEFAULT_RAM_MB,
                    "cpus": DEFAULT_CPUS,
                    "persistent": True,
                },
                timeout=HTTP_TIMEOUT,
            ),
            service_proc=service_proc,
            gateway_proc=gateway_proc,
        )
        source_id = create["id"]
        assert create["name"] == source_name
        assert source_id != source_name
        _assert_uuid_route_id(source_id)
        _assert_timing_budget(timing, p95_ms=45_000.0, max_ms=45_000.0, cpu_s=10.0)
        assert wait_exec_ready(operator_client, source_id, timeout=EXEC_READY_TIMEOUT)

        for contract in (
            RouteContract(
                "GET", f"/vms/{source_id}/status", None, {"id", "name", "status"}, dict
            ),
            RouteContract(
                "GET", f"/vms/{source_id}/info", None, {"id", "name", "status"}, dict
            ),
            RouteContract(
                "GET",
                f"/vms/{source_id}/stats/detail",
                None,
                {
                    "model_stats",
                    "model_events",
                    "tool_events",
                    "http_events",
                    "dns_events",
                    "file_events",
                    "process_events",
                    "audit_events",
                    "credential_events",
                    "body_blobs",
                },
                dict,
            ),
            RouteContract("GET", "/vms/list", None, {"sandboxes"}, dict),
        ):
            timing = _measure_route_windows(
                f"gateway {contract.path}",
                lambda c=contract, route_client=gateway_client: _assert_contract(route_client, c),
                service_proc=service_proc,
                gateway_proc=gateway_proc,
                samples=HOT_ROUTE_REFERENCE_SAMPLES,
            )
            budget = _scaled_hot_route_budget(
                contract.path,
                gateway=True,
                samples=HOT_ROUTE_REFERENCE_SAMPLES,
            )
            _assert_timing_budget(
                timing,
                p95_ms=max(budget.p95_ms, 350.0),
                p99_ms=max(budget.p99_ms, 500.0),
                max_ms=None,
                cpu_s=budget.cpu_s,
            )

        running_status = operator_client.get(f"/vms/{source_id}/status", timeout=30)
        assert running_status["id"] == source_id
        assert running_status["name"] == source_name
        assert running_status["status"] == "Running"
        assert running_status["persistent"] is True
        assert running_status["can_resume"] is False
        assert running_status["available_actions"] == [
            *(["pause"] if WARM_SUSPEND else []), "stop", "fork", "delete",
        ]
        running_info = operator_client.get(f"/vms/{source_id}/info", timeout=30)
        assert running_info["name"] == source_name
        assert running_info["status"] == "Running"
        _assert_vm_row(
            operator_client.get("/vms/list", timeout=30),
            source_id,
            status="Running",
            persistent=True,
        )

        exec_payload, timing = _measure_once(
            "gateway /vms/{id}/exec",
            lambda: operator_client.post(
                f"/vms/{source_id}/exec",
                {
                    "command": "printf route-lifecycle-ok",
                    "timeout_secs": EXEC_TIMEOUT_SECS,
                },
                timeout=EXEC_TIMEOUT_SECS + 5,
            ),
            service_proc=service_proc,
            gateway_proc=gateway_proc,
        )
        assert exec_payload["exit_code"] == 0
        assert exec_output_text(exec_payload) == "route-lifecycle-ok"
        _assert_timing_budget(timing, p95_ms=10_000.0, max_ms=10_000.0, cpu_s=1.0)
        detail = operator_client.get(f"/vms/{source_id}/stats/detail", timeout=30)
        exec_rows = [row for row in detail["process_events"] if row["command"] == "printf route-lifecycle-ok"]
        assert len(exec_rows) == 1, exec_rows
        exec_event_id = exec_rows[0]["event_id"]
        _assert_archived_exec_body(operator_client, source_id, exec_event_id)

        fork_payload, timing = _measure_once(
            "gateway /vms/{id}/fork",
            lambda: operator_client.post(
                f"/vms/{source_id}/fork",
                {"name": child_name, "description": "Ironbank route lifecycle child"},
                timeout=60,
            ),
            service_proc=service_proc,
            gateway_proc=gateway_proc,
        )
        child_id = fork_payload["id"]
        assert fork_payload["name"] == child_name
        assert child_id != child_name
        _assert_uuid_route_id(child_id)
        assert fork_payload["size_bytes"] > 0
        _assert_timing_budget(timing, p95_ms=20_000.0, max_ms=20_000.0, cpu_s=5.0)
        child_status = operator_client.get(f"/vms/{child_id}/status", timeout=30)
        assert child_status["id"] == child_id
        assert child_status["status"] == "Stopped"
        assert child_status["persistent"] is True
        assert child_status["can_resume"] is True
        _assert_archived_exec_body(gateway_client, child_id, exec_event_id)

        delete_child, timing = _measure_once(
            "gateway /vms/{child}/delete",
            lambda: operator_client.delete(f"/vms/{child_id}/delete", timeout=60),
            service_proc=service_proc,
            gateway_proc=gateway_proc,
        )
        assert delete_child == {"success": True}
        _assert_timing_budget(timing, p95_ms=5_000.0, max_ms=5_000.0, cpu_s=1.0)
        _assert_vm_absent(operator_client.get("/vms/list", timeout=30), child_id)

        before_pause = operator_client.get(f"/vms/{source_id}/info", timeout=30)
        pause_payload, timing = _measure_once(
            "gateway /vms/{id}/pause",
            lambda: operator_client.call_json("POST", f"/vms/{source_id}/pause", {}, timeout=45),
            service_proc=service_proc,
            gateway_proc=gateway_proc,
        )
        if WARM_SUSPEND:
            assert pause_payload == (200, {"success": True})
        else:
            assert pause_payload[0] == 501 and "warm suspend is disabled" in pause_payload[1]["error"]
        _assert_timing_budget(timing, p95_ms=20_000.0, max_ms=20_000.0, cpu_s=5.0)
        if WARM_SUSPEND:
            suspended_status = operator_client.get(f"/vms/{source_id}/status", timeout=30)
            assert suspended_status["status"] == "Suspended"
            assert suspended_status["persistent"] is True
            assert suspended_status["can_resume"] is True
            resume_payload, timing = _measure_once(
                "gateway /vms/{id}/resume from suspended",
                lambda: operator_client.post(f"/vms/{source_id}/resume", {}, timeout=HTTP_TIMEOUT),
                service_proc=service_proc,
                gateway_proc=gateway_proc,
            )
            assert resume_payload["id"] == source_id
            _assert_timing_budget(timing, p95_ms=45_000.0, max_ms=45_000.0, cpu_s=10.0)
        else:
            after_pause = operator_client.get(f"/vms/{source_id}/info", timeout=30)
            assert after_pause["status"] == "Running" and after_pause["pid"] == before_pause["pid"]
        _assert_archived_exec_body(operator_client, source_id, exec_event_id)

        stop_payload, timing = _measure_once(
            "gateway /vms/{id}/stop",
            lambda: operator_client.post(f"/vms/{source_id}/stop", {}, timeout=30),
            service_proc=service_proc,
            gateway_proc=gateway_proc,
        )
        assert stop_payload == {"success": True, "persistent": True}
        _assert_timing_budget(timing, p95_ms=10_000.0, max_ms=10_000.0, cpu_s=2.0)
        stopped_status = operator_client.get(f"/vms/{source_id}/status", timeout=30)
        assert stopped_status["status"] == "Stopped"
        assert stopped_status["persistent"] is True
        assert stopped_status["can_resume"] is True

        resume_payload, timing = _measure_once(
            "gateway /vms/{id}/resume from stopped",
            lambda: operator_client.post(f"/vms/{source_id}/resume", {}, timeout=HTTP_TIMEOUT),
            service_proc=service_proc,
            gateway_proc=gateway_proc,
        )
        assert resume_payload["id"] == source_id
        _assert_timing_budget(timing, p95_ms=45_000.0, max_ms=45_000.0, cpu_s=10.0)
        assert wait_exec_ready(operator_client, source_id, timeout=EXEC_READY_TIMEOUT)
        _assert_archived_exec_body(gateway_client, source_id, exec_event_id)

        delete_source, timing = _measure_once(
            "gateway /vms/{id}/delete",
            lambda: operator_client.delete(f"/vms/{source_id}/delete", timeout=60),
            service_proc=service_proc,
            gateway_proc=gateway_proc,
        )
        assert delete_source == {"success": True}
        _assert_timing_budget(timing, p95_ms=5_000.0, max_ms=5_000.0, cpu_s=1.0)
        _assert_vm_absent(operator_client.get("/vms/list", timeout=30), source_id)

        purge_payload, timing = _measure_once(
            "gateway /purge",
            lambda: operator_client.post("/purge", {"all": True}, timeout=60),
            service_proc=service_proc,
            gateway_proc=gateway_proc,
        )
        assert {"purged", "persistent_purged", "ephemeral_purged"} <= set(purge_payload)
        _assert_timing_budget(timing, p95_ms=5_000.0, max_ms=5_000.0, cpu_s=1.0)
    finally:
        if gateway is not None:
            gateway.stop()
        with contextlib.suppress(Exception):
            service.client().delete(f"/vms/{child_id}/delete", timeout=30)
        with contextlib.suppress(Exception):
            service.client().delete(f"/vms/{source_id}/delete", timeout=30)
        service.stop()
