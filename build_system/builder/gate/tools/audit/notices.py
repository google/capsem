"""Tell a library that lost its maintainer from a finding that can hurt a user."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Any

#: One printable token: these reach a workflow output and an issue body.
_TOKEN = re.compile(r"[A-Za-z0-9][A-Za-z0-9._+@/-]*")
PREFIX = "no longer maintained: "


def _only_unmaintained(vulnerability: dict[str, Any]) -> bool:
    affected = vulnerability["affected"]
    return bool(affected) and not vulnerability.get("severity") and all(
        entry["database_specific"]["informational"] == "unmaintained"
        and not entry["database_specific"].get("cvss")
        for entry in affected
    )


def _package_notices(package: dict[str, Any]) -> set[str] | None:
    found = package["vulnerabilities"]
    named = {entry["id"] for entry in found}
    for group in package["groups"]:
        # An alias is the same finding in another database, which may score it.
        if group["max_severity"] or not {*group["ids"], *group["aliases"]} <= named:
            return None
    identity = package["package"]
    tokens = [*named, identity["name"], identity["version"]]
    if not found or not all(map(_only_unmaintained, found)) or not all(map(_TOKEN.fullmatch, tokens)):
        return None
    return {f"{advisory} {identity['name']} {identity['version']}" for advisory in named}


def unmaintained(report: str) -> tuple[str, ...] | None:
    """Every finding, when all are unmaintained notices; None when any blocks.

    A report this cannot read blocks: only the exact marking lets one through.
    """
    notices: set[str] = set()
    try:
        for source in json.loads(report)["results"]:
            for package in source["packages"]:
                named = _package_notices(package)
                if named is None:
                    return None
                notices |= named
    except (AttributeError, KeyError, TypeError, ValueError):
        return None
    return tuple(sorted(notices)) or None


def publish(messages: tuple[str, ...], github_output: Path | None) -> None:
    """Hand the daily audit the libraries its tracking issue names."""
    if github_output is None:
        return
    named = [message.removeprefix(PREFIX) for message in messages if message.startswith(PREFIX)]
    with github_output.open("a", encoding="utf-8") as output:
        output.write(f"unmaintained={'; '.join(named)}\n")
