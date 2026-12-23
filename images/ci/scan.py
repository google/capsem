"""Refuse a built image that ships a critical vulnerability with a known fix.

Runs the OSV-Scanner the dependency audit pins (config/gate.toml
[audits.dependency_policy.tool]) over the image as built. Only a finding this
repository can act on fails: a critical (CVSS 9 or above) with a fixed version
in the package's own ecosystem, which a snapshot or version pin can reach.

Usage: python -m images.ci.scan --image TAG
"""

from __future__ import annotations

import argparse
import json
import subprocess
import tempfile
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from typing import Any

from capsem_builder.cache.config import load_paths
from capsem_builder.gate.config import load
from capsem_builder.gate.tools.audit.dependencies import materialize

ROOT = Path(__file__).resolve().parents[2]
CRITICAL = 9.0
TIMEOUT = 900
#: Debian owns these Python packages and patches them under its own versions,
#: which the dpkg finding for the same package already reports.
DEBIAN_PYTHON = "/usr/lib/python3/dist-packages/"
#: A Go main module built without a version cannot be compared with a fix.
UNVERSIONED = "(devel)"


def _score(group: Mapping[str, Any]) -> float:
    try:
        return float(group.get("max_severity") or 0)
    except ValueError:
        return 0.0


def _fixes(vulnerability: Mapping[str, Any], name: str, ecosystem: str) -> set[str]:
    return {
        event["fixed"]
        for affected in vulnerability.get("affected", [])
        if affected.get("package", {}).get("name") == name
        and affected["package"].get("ecosystem") == ecosystem
        for span in affected.get("ranges", [])
        for event in span.get("events", [])
        if "fixed" in event
    }


def fixable_criticals(report: Mapping[str, Any]) -> Iterator[str]:
    """One line per critical in an OSV report that a version bump would fix."""
    for result in report.get("results") or []:
        source = "/" + result["source"]["path"].lstrip("/")
        for found in result["packages"]:
            package = found["package"]
            if package["version"] == UNVERSIONED or source.startswith(DEBIAN_PYTHON):
                continue
            by_id = {entry["id"]: entry for entry in found.get("vulnerabilities", [])}
            for group in found.get("groups", []):
                if _score(group) < CRITICAL:
                    continue
                fixed = {
                    version
                    for identifier in group["ids"]
                    for version in _fixes(
                        by_id.get(identifier, {}), package["name"], package["ecosystem"]
                    )
                }
                if fixed:
                    name = package.get("os_package_name") or package["name"]
                    yield (
                        f"{name} {package['version']} ({source}): "
                        f"{', '.join(group['ids'])}; fixed in {', '.join(sorted(fixed))}"
                    )


def scan(image: str) -> dict[str, Any]:
    tool = materialize(load_paths(ROOT), load(ROOT).audits.dependency_policy.tool)
    with tempfile.TemporaryDirectory() as scratch:
        archive = Path(scratch) / "image.tar"
        subprocess.run(
            ["docker", "save", image, "--output", str(archive)], check=True, timeout=TIMEOUT
        )
        result = subprocess.run(
            [str(tool.path), "scan", "image", "--archive", "--format=json", "--verbosity=error",
             str(archive)],
            capture_output=True, text=True, timeout=TIMEOUT, check=False,
        )
    # 1 is "vulnerabilities found"; any other failure is a scan that did not
    # happen and must not read as a clean image.
    if result.returncode not in (0, 1):
        raise RuntimeError(f"image scan failed ({result.returncode}): {result.stderr.strip()}")
    return json.loads(result.stdout)


def main(argv: Sequence[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--image", required=True, help="local tag of the built image")
    args = parser.parse_args(argv)
    findings = sorted(set(fixable_criticals(scan(args.image))))
    if findings:
        raise SystemExit("critical vulnerabilities with a published fix:\n" + "\n".join(findings))
    print(f"no fixable critical vulnerability in {args.image}")


if __name__ == "__main__":
    main()
