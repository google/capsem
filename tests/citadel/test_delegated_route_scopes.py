"""Every service route is classified operator-only or delegated with a scope."""

from __future__ import annotations

import re
from pathlib import Path

import pytest
from helpers.route_inventory import function_operations

ROOT = Path(__file__).resolve().parents[2]
SERVICE = ROOT / "crates/capsem-service/src"
ACCESS = SERVICE / "service_peer/access.rs"
SCOPE_RATIONALE = """
Issue #407 makes delegated access an authorization boundary: a delegate reaches
a route only through a reviewed row in service_peer/access.rs. Add every new
route there, as Operator unless a delegated operation and its target check were
reviewed. An unlisted route is refused at runtime; this guard makes the choice
visible in the change that adds the route.
"""
# Rows a delegate may use. Changing this set changes what an agent can reach.
DELEGATED = {
    "OwnGrant": 1,
    "Discover": 6,
    "EnvironmentList": 1,
    "Environment": 6,
    "Propose": 3,
    "CancelOwn": 1,
    "OwnRequest": 1,
    "Launch": 2,
    "SessionInspect": 5,
    "SessionExecute": 3,
    "ManagedList": 1,
    "Managed": 17,
}


def classified(source: str) -> list[tuple[str, str]]:
    table = re.search(r"const ROUTES: &\[\(&str, &str, Access\)\] = &\[\n(.*?)\n\];", source, re.S)
    assert table, SCOPE_RATIONALE
    rows = []
    entry = r'\(\s*"([A-Z]+)",\s*"(/[^"]*)",\s*([A-Za-z]+),?\s*\),?'
    remainder = re.sub(entry, lambda row: rows.append((f"{row[1]} {row[2]}", row[3])) or "", table[1])
    assert not remainder.strip(), f"unreadable route rows: {remainder.strip()[:200]}{SCOPE_RATIONALE}"
    return rows


def validate(rows: list[tuple[str, str]], registered: set[str]) -> None:
    routes = [route for route, _ in rows]
    assert len(routes) == len(set(routes)), f"duplicate route rows{SCOPE_RATIONALE}"
    assert not registered - set(routes), f"unclassified: {sorted(registered - set(routes))}{SCOPE_RATIONALE}"
    assert not set(routes) - registered, f"not registered: {sorted(set(routes) - registered)}{SCOPE_RATIONALE}"
    counts: dict[str, int] = {}
    for _, access in rows:
        if access != "Operator":
            counts[access] = counts.get(access, 0) + 1
    assert counts == DELEGATED, f"delegated reach changed: {counts}{SCOPE_RATIONALE}"


def test_every_registered_route_is_classified() -> None:
    registered = function_operations(SERVICE / "router_runtime.rs", "fn build_service_router")
    validate(classified(ACCESS.read_text()), registered)


def test_the_middleware_has_no_route_list_beside_the_table() -> None:
    source = (SERVICE / "service_peer.rs").read_text()
    delegated = source.split("if let Some(grant) = actor.agent_grant()", 1)
    assert len(delegated) == 2, SCOPE_RATIONALE
    block = delegated[1].split("next.run(request)", 1)[0]
    assert "access::classify(" in block and '"/' not in block, SCOPE_RATIONALE


@pytest.mark.parametrize("change", ["missing", "stale", "duplicate", "widened"])
def test_a_changed_table_fails(change: str) -> None:
    rows = classified(ACCESS.read_text())
    registered = {route for route, _ in rows}
    if change == "missing":
        registered.add("POST /vms/{id}/new-power")
    elif change == "stale":
        registered.remove("POST /vms/create")
    elif change == "duplicate":
        rows.append(rows[0])
    else:
        index = next(i for i, (_, access) in enumerate(rows) if access == "Operator")
        rows[index] = (rows[index][0], "Managed")
    with pytest.raises(AssertionError, match="authorization boundary"):
        validate(rows, registered)
