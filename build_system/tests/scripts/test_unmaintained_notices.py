"""A library without a maintainer is reported; anything that can hurt a user blocks.

An "unmaintained" notice for chrono stopped three nightlies in December 2026.
It names no flaw and has no fix to move to, so holding a release protects nobody.
"""

from __future__ import annotations

import copy
import json
import subprocess
from pathlib import Path

import pytest
import yaml
from capsem_builder.cache.tools import MaterializedTool
from capsem_builder.gate.config import for_root
from capsem_builder.gate.tools.audit import dependencies as audit
from capsem_builder.gate.tools.audit import notices

ROOT = Path(__file__).resolve().parents[3]
POLICY = for_root(ROOT).audits.dependency_policy
ID = "RUSTSEC-2099-0001"


def _package() -> dict:
    """The shape OSV-Scanner 2.5.1 reports for a RustSec unmaintained notice."""
    return {
        "package": {"name": "quiet", "version": "1.2.3", "ecosystem": "crates.io"},
        "groups": [{"ids": [ID], "aliases": [ID], "max_severity": ""}],
        "vulnerabilities": [{
            "id": ID,
            "affected": [{"database_specific": {"cvss": None, "informational": "unmaintained"}}],
        }],
    }


def _report(*packages: dict) -> str:
    return json.dumps({"results": [{"source": {"path": "Cargo.lock"}, "packages": list(packages)}]})


def test_an_unmaintained_library_is_a_notice() -> None:
    assert notices.unmaintained(_report(_package(), _package())) == (f"{ID} quiet 1.2.3",)


def _changed(change: str) -> dict:
    package = copy.deepcopy(_package())
    entry, group = package["vulnerabilities"][0], package["groups"][0]
    detail = entry["affected"][0]["database_specific"]
    if change == "unsound":
        detail["informational"] = "unsound"
    elif change == "vulnerability":
        detail["informational"] = None
    elif change == "cvss":
        detail["cvss"] = "CVSS:3.1/AV:N"
    elif change == "severity":
        entry["severity"] = [{"type": "CVSS_V3", "score": "CVSS:3.1/AV:N"}]
    elif change == "group severity":
        group["max_severity"] = "7.5"
    elif change == "alias":
        group["aliases"].append("CVE-2099-1")
    elif change == "ungrouped":
        group["ids"].append("GHSA-aaaa-bbbb-cccc")
    elif change == "affected":
        entry["affected"].append({"database_specific": {}})
    elif change == "nothing affected":
        entry["affected"] = []
    elif change == "nothing named":
        package["vulnerabilities"] = []
    elif change == "forged output":
        package["package"]["name"] = "quiet\nother=1"
    return package


@pytest.mark.parametrize("change", [
    "unsound", "vulnerability", "cvss", "severity", "group severity", "alias", "ungrouped",
    "affected", "nothing affected", "nothing named", "forged output",
])
def test_anything_else_blocks_even_beside_a_notice(change: str) -> None:
    assert notices.unmaintained(_report(_package(), _changed(change))) is None


@pytest.mark.parametrize("output", ["", "finding", "[]", "{}", '{"results": []}', '{"results": [{}]}'])
def test_an_unreadable_report_blocks(output: str) -> None:
    assert notices.unmaintained(output) is None


@pytest.mark.parametrize(("package", "code", "expected"), [
    (_package(), 1, 0),
    (_changed("unsound"), 1, 1),
    (_package(), 2, 2),
])
def test_the_audit_passes_only_on_notices_and_names_them(
    package: dict, code: int, expected: int, monkeypatch, tmp_path: Path, capsys,
) -> None:
    recorded: list[tuple[str, ...]] = []
    monkeypatch.setattr(audit, "load_paths", lambda _root: None)
    monkeypatch.setattr(audit, "reusable", lambda *_a, **_k: None)
    monkeypatch.setattr(audit, "record_clean", lambda *_a, messages, **_k: recorded.append(messages))
    monkeypatch.setattr(audit, "_stale_exceptions", lambda *_a: [])
    tool = MaterializedTool(path=tmp_path / "osv", sha256="0" * 64, cache_hit=True)
    output = tmp_path / "output"
    status = audit.audit_dependencies(
        ROOT, POLICY, resolve=lambda *_: tool, github_output=output,
        runner=lambda command, **_k: subprocess.CompletedProcess(command, code, _report(package), ""),
    )
    assert status == expected
    line = f"unmaintained={ID} quiet 1.2.3\n"
    assert (output.read_text() if output.exists() else "") == (line if expected == 0 else "")
    assert bool(recorded) is (expected == 0)
    if expected == 0:
        assert f"no longer maintained: {ID} quiet 1.2.3" in capsys.readouterr().out


def test_the_daily_audit_keeps_one_issue_naming_the_libraries() -> None:
    steps = yaml.safe_load((ROOT / ".github/workflows/security-audit.yaml").read_text())["jobs"]["audit"]["steps"]
    scan = next(step for step in steps if "audit-dependencies.py" in step.get("run", ""))
    assert scan["run"].endswith('--github-output "$GITHUB_OUTPUT"')
    found = f"steps.{scan['id']}.outputs.unmaintained"
    report = next(step for step in steps if found in str(step.get("with")))
    assert steps.index(report) == steps.index(scan) + 1, "a later failure must not hide the notice"
    assert report["uses"] == "./.github/actions/scheduled-run-alert"
    assert "always()" not in report["if"], "a scan that failed knows nothing about notices"
    assert report["with"]["outcome"] == f"${{{{ {found} == '' && 'success' || 'failure' }}}}"
    assert found in report["with"]["detail"]
