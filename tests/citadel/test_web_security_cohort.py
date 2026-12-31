"""Offline downgrade guards supplement the live dependency advisory audit."""

import json
from pathlib import Path

import pytest
import yaml
from packaging.version import Version

ROOT = Path(__file__).resolve().parents[2]
WORKSPACES = ("web/app", "web/docs", "web/marketing", "build_system/release_site", "mcp/typescript", "sdk/typescript")
SECURITY_FLOORS = {
    "astro": "7.2.8",  # GHSA-26w7-cxv4-gfx2
    "sharp": "0.35.4",  # GHSA-rgj7-g3m4-5g8c
    "vitest": "4.1.11",  # GHSA-82fw-gwwq-j7x9
    "@vitest/mocker": "4.1.11",
    "js-yaml": "4.3.3",  # GHSA-2xrw-5p2q-h55j; this repo overrides to v4
    "svgo": "4.1.0",  # GHSA-w27v-7q3p-w38r; this repo uses v4
    "vite": "8.3.7",  # GHSA-p4f5-76q4-ffq7
    "hono": "4.13.26",  # GHSA-fchq-xxfc-3c5m
    "minimatch": "11.0.25",  # GHSA-p9q2-3w37-w9wr
    "parse5": "8.1.1",  # GHSA-wp8c-jm64-5g84
    "postcss-selector-parser": "7.1.8",  # GHSA-67xj-gfww-g738; this repo uses v7
    "semver": "7.8.6",  # GHSA-rfgr-cjwv-66j6
}
SECURITY_COHORT_RATIONALE = (
    "The September 2026 macOS baseline stopped at dependency auditing. "
    "Every web lock must retain the patched cohort, including transitive copies; "
    "a clean cached advisory result must not permit a lockfile downgrade. "
    "The live audit remains authoritative for newly published advisories. "
    "See skills/dev-ci/SKILL.md and the GHSA identifiers beside each floor."
)


def _unsafe(packages: dict) -> list[str]:
    findings = []
    for key in packages:
        name, version = key.rsplit("@", 1)
        floor = SECURITY_FLOORS.get(name)
        if floor and Version(version) < Version(floor):
            findings.append(key)
    return findings


@pytest.mark.parametrize("workspace", WORKSPACES)
def test_all_locked_web_copies_retain_security_fixes(workspace: str) -> None:
    lock = yaml.safe_load((ROOT / workspace / "pnpm-lock.yaml").read_text())
    assert lock["packages"], SECURITY_COHORT_RATIONALE
    assert not (unsafe := _unsafe(lock["packages"])), (
        f"{workspace}: {unsafe}\n{SECURITY_COHORT_RATIONALE}"
    )


@pytest.mark.parametrize("name,floor", SECURITY_FLOORS.items())
def test_guard_rejects_an_older_transitive_copy_beside_a_fixed_one(name, floor) -> None:
    version = Version(floor)
    older = f"{version.major}.{version.minor}.{version.micro - 1}"
    if version.micro == 0:
        older = f"{version.major}.{version.minor - 1}.99"
    assert _unsafe({f"{name}@{floor}": {}, f"{name}@{older}": {}}) == [f"{name}@{older}"]
    assert _unsafe({f"{name}@{floor}": {}}) == []


@pytest.mark.parametrize("workspace", WORKSPACES)
def test_every_declared_override_is_the_one_in_force(workspace: str) -> None:
    """pnpm ignores the workspace file's overrides when package.json has some."""
    root = ROOT / workspace
    declared = json.loads((root / "package.json").read_text()).get("pnpm", {}).get("overrides", {})
    settings = root / "pnpm-workspace.yaml"
    if settings.is_file():
        declared = {**(yaml.safe_load(settings.read_text()).get("overrides") or {}), **declared}
    in_force = yaml.safe_load((root / "pnpm-lock.yaml").read_text()).get("overrides", {})
    assert declared == in_force, (
        f"{workspace}: these overrides are declared but not in the lock, so they protect nothing: "
        f"{sorted(declared.items() - in_force.items())}"
    )
