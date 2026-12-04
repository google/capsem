"""Release graph diff policy tests."""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
from copy import deepcopy
from pathlib import Path

import blake3
import pytest

PROJECT_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = PROJECT_ROOT / "build_system" / "scripts" / "release" / "check-release-graph-diff.py"
FIXTURE_GRAPH = (
    PROJECT_ROOT / "tests" / "capsem-release" / "fixtures" / "release-graph-stable-nightly.json"
)


def test_binary_allowed_diff(tmp_path: Path) -> None:
    old = _graph()
    new = deepcopy(old)
    new["channels"]["stable"]["manifests"][0]["digest"]["sha256"] = "c" * 64
    new["manifests"]["stable"]["1.0.2"]["packages"][0]["digest"]["sha256"] = "d" * 64
    new["manifests"]["stable"]["1.0.2"]["packages"][0]["binaries"][0]["digest"]["blake3"] = "e" * 64

    result = _run_policy(tmp_path, old, new, "--lane", "binary", "--channel", "stable")

    assert result.returncode == 0, result.stderr


def test_runtime_allowed_diff(tmp_path: Path) -> None:
    old = _graph()
    new = deepcopy(old)
    new["channels"]["nightly"]["manifests"][0]["digest"]["sha256"] = "c" * 64
    new["manifests"]["nightly"]["1.0.2"]["runtime"]["architectures"][0]["images"][0]["digest"][
        "blake3"
    ] = "d" * 64

    result = _run_policy(tmp_path, old, new, "--lane", "runtime", "--channel", "nightly")

    assert result.returncode == 0, result.stderr


def test_cross_channel_change_rejected_without_allowance(tmp_path: Path) -> None:
    old = _graph()
    new = deepcopy(old)
    new["channels"]["stable"]["manifests"][0]["digest"]["sha256"] = "c" * 64
    new["manifests"]["stable"]["1.0.2"]["runtime"]["revision"] = "1.1.1"
    new["manifests"]["nightly"]["1.0.2"]["runtime"]["revision"] = "1.1.1"

    result = _run_policy(tmp_path, old, new, "--lane", "runtime", "--channel", "nightly")

    assert result.returncode == 1
    assert "channels.stable.manifests.0.digest.sha256" in result.stderr
    assert "manifests.stable.1.0.2.runtime.revision" in result.stderr
    assert "manifests.nightly.1.0.2.runtime.revision" not in result.stderr


def test_runtime_lane_rejects_package_changes(tmp_path: Path) -> None:
    old = _graph()
    new = deepcopy(old)
    new["manifests"]["nightly"]["1.0.2"]["packages"][0]["digest"]["sha256"] = "d" * 64

    result = _run_policy(tmp_path, old, new, "--lane", "runtime", "--channel", "nightly")

    assert result.returncode == 1
    assert "manifests.nightly.1.0.2.packages.0.digest.sha256" in result.stderr


def test_binary_lane_rejects_runtime_changes(tmp_path: Path) -> None:
    old = _graph()
    new = deepcopy(old)
    new["manifests"]["stable"]["1.0.2"]["runtime"]["revision"] = "1.1.1"

    result = _run_policy(tmp_path, old, new, "--lane", "binary", "--channel", "stable")

    assert result.returncode == 1
    assert "manifests.stable.1.0.2.runtime.revision" in result.stderr


def test_binary_lane_rejects_other_channel_binary_changes(tmp_path: Path) -> None:
    old = _graph()
    new = deepcopy(old)
    new["manifests"]["stable"]["1.0.2"]["packages"][0]["binaries"][0]["digest"]["sha256"] = "c" * 64
    new["manifests"]["nightly"]["1.0.2"]["packages"][0]["digest"]["sha256"] = "d" * 64

    result = _run_policy(tmp_path, old, new, "--lane", "binary", "--channel", "stable")

    assert result.returncode == 1
    assert "manifests.nightly.1.0.2.packages.0.digest.sha256" in result.stderr
    assert "manifests.stable.1.0.2.packages.0.binaries.0.digest.sha256" not in result.stderr


def test_fixture_can_mutate_nightly_runtime_only(tmp_path: Path) -> None:
    old = json.loads(FIXTURE_GRAPH.read_text(encoding="utf-8"))
    new = deepcopy(old)
    new["channels"]["nightly"]["manifests"][0]["digest"]["sha256"] = "f" * 64
    new["manifests"]["nightly"]["1.0.2"]["runtime"]["architectures"][0]["images"][0]["digest"][
        "sha256"
    ] = "e" * 64

    result = _run_policy(tmp_path, old, new, "--lane", "runtime", "--channel", "nightly")

    assert result.returncode == 0, result.stderr
    assert new["channels"]["stable"] == old["channels"]["stable"]
    assert new["manifests"]["stable"] == old["manifests"]["stable"]


@pytest.mark.parametrize("lane", ["binary", "runtime"])
def test_release_lanes_preserve_catalog_source_metadata(tmp_path: Path, lane: str) -> None:
    old = _graph()
    old["manifests"]["stable"]["1.0.2"]["catalogs"] = {
        "skills": {"reference": "ghcr.io/google/capsem/skills:stable", "schema_version": 1}
    }
    new = deepcopy(old)
    new["channels"]["stable"]["manifests"][0]["digest"]["sha256"] = "c" * 64
    manifest = new["manifests"]["stable"]["1.0.2"]
    if lane == "binary":
        manifest["packages"][0]["digest"]["sha256"] = "d" * 64
    else:
        manifest["runtime"]["revision"] = "1.1.1"
    result = _run_policy(tmp_path, old, new, "--lane", lane, "--channel", "stable")
    assert result.returncode == 0, result.stderr

    manifest["catalogs"]["skills"]["reference"] = "ghcr.io/google/capsem/skills:changed"
    result = _run_policy(tmp_path, old, new, "--lane", lane, "--channel", "stable")
    assert result.returncode == 1
    assert "manifests.stable.1.0.2.catalogs.skills.reference" in result.stderr


@pytest.mark.parametrize(
    ("before", "after"),
    [(None, "stable"), ("stable", "next"), ("stable", None)],
)
def test_manifest_only_lane_accepts_explicit_catalog_source_edits(
    tmp_path: Path, before: str | None, after: str | None
) -> None:
    old = _graph()
    new = deepcopy(old)
    for graph, tag in ((old, before), (new, after)):
        if tag is not None:
            graph["manifests"]["stable"]["1.0.2"]["catalogs"] = {
                "skills": {"reference": f"ghcr.io/google/capsem/skills:{tag}", "schema_version": 1}
            }
    new["channels"]["stable"]["manifests"][0]["digest"]["sha256"] = "c" * 64

    result = _run_policy(tmp_path, old, new, "--lane", "channel", "--channel", "stable")
    assert result.returncode == 0, result.stderr

    manifest = new["manifests"]["stable"]["1.0.2"]
    manifest["packages"][0]["digest"]["sha256"] = "d" * 64
    manifest["runtime"]["architectures"][0]["images"][0]["digest"]["blake3"] = "e" * 64
    new["manifests"]["nightly"]["1.0.2"]["catalogs"] = {
        "skills": {"reference": "ghcr.io/google/capsem/skills:nightly", "schema_version": 1}
    }

    result = _run_policy(tmp_path, old, new, "--lane", "channel", "--channel", "stable")
    assert result.returncode == 1
    assert "manifests.stable.1.0.2.packages.0.digest.sha256" in result.stderr
    assert "manifests.stable.1.0.2.runtime.architectures.0.images.0.digest.blake3" in result.stderr
    assert "manifests.nightly.1.0.2.catalogs" in result.stderr
    assert "manifests.stable.1.0.2.catalogs" not in result.stderr


def _run_policy(
    tmp_path: Path, old: dict, new: dict, *args: str
) -> subprocess.CompletedProcess[str]:
    old_path = tmp_path / "old.json"
    new_path = tmp_path / "new.json"
    old_path.write_text(json.dumps(old), encoding="utf-8")
    new_path.write_text(json.dumps(new), encoding="utf-8")
    return subprocess.run(
        [
            sys.executable,
            str(SCRIPT),
            "--old",
            str(old_path),
            "--new",
            str(new_path),
            *args,
        ],
        check=False,
        text=True,
        capture_output=True,
    )


def _graph() -> dict:
    return {
        "channels": {
            "stable": {
                "manifests": [
                    {
                        "version": "1.0.2",
                        "status": "current",
                        "url": "/assets/stable/manifest.json",
                        "digest": _digest("a"),
                    }
                ]
            },
            "nightly": {
                "manifests": [
                    {
                        "version": "1.0.2",
                        "status": "current",
                        "url": "/assets/nightly/manifest.json",
                        "digest": _digest("b"),
                    }
                ]
            },
        },
        "manifests": {
            "stable": {"1.0.2": _manifest("stable", "1.0.2")},
            "nightly": {"1.0.2": _manifest("nightly", "1.0.2")},
        },
    }


def _manifest(channel: str, version: str) -> dict:
    return {
        "version": version,
        "status": "current",
        "packages": [
            {
                "name": f"capsem-{channel}.pkg",
                "digest": _digest(f"{channel}-package"),
                "binaries": [
                    {
                        "name": "capsem",
                        "installed_path": "/usr/local/bin/capsem",
                        "digest": _digest(f"{channel}-binary"),
                    }
                ],
            }
        ],
        "runtime": _runtime(channel),
    }


def _runtime(channel: str) -> dict:
    return {
        "revision": f"1.1.0-{channel}",
        "min_capsem_version": "1.4.0",
        "architectures": [
            {
                "architecture": "arm64",
                "software": [],
                "images": [{"kind": "rootfs", "digest": _digest("a")}],
                "evidence": [{"kind": "abom", "digest": _digest("b")}],
            }
        ],
    }


def _digest(seed: str) -> dict:
    payload = seed.encode("utf-8")
    return {
        "sha256": hashlib.sha256(payload).hexdigest(),
        "blake3": blake3.blake3(payload).hexdigest(),
    }
