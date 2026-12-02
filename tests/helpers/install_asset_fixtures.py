"""Synthetic asset manifests and byte cohorts for installed updater tests."""

from __future__ import annotations

import hashlib
import json
import subprocess
from pathlib import Path

from capsem_builder.release.tools.local_release_glowup import PREVIEW_ARTIFACT_BASE

ASSET_VERSION = "2030.0101.1"
NEW_ASSET_VERSION = "2030.0101.2"


def _blake3(data: bytes) -> str:
    # Prefer the `blake3` module if present (capsem uses it), fall back to
    # shelling out to `b3sum` which is a dev-env requirement via `just doctor`.
    try:
        import blake3 as b3  # type: ignore

        return b3.blake3(data).hexdigest()
    except ImportError:
        pass
    proc = subprocess.run(
        ["b3sum", "--no-names"],
        input=data,
        capture_output=True,
        check=True,
    )
    return proc.stdout.decode().strip().split()[0]


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


# Fixtures must not exclude the binary under test. A literal "1.0.0" floor here
# silently skipped every asset release once the project moved below that line,
# and the tests reported "no compatible asset release" as if the product were
# broken. Deriving it from the workspace version keeps the fixture honest
# through the next line change too.
def _fixture_min_binary() -> str:
    cargo = Path(__file__).resolve().parents[2] / "Cargo.toml"
    for line in cargo.read_text(encoding="utf-8").splitlines():
        if line.startswith("version = "):
            major, minor, *_ = line.split('"')[1].split(".")
            return f"{major}.{minor}.0"
    raise RuntimeError("workspace version not found in Cargo.toml")


def _make_manifest(arch: str, files: dict[str, bytes], asset_version: str = ASSET_VERSION) -> dict:
    """Build a minimal v2 manifest for the given arch + byte blobs."""
    return {
        "format": 2,
        "refresh_policy": "24h",
        "assets": {
            "current": asset_version,
            "releases": {
                asset_version: {
                    "date": "2030-01-01",
                    "deprecated": False,
                    "min_binary": _fixture_min_binary(),
                    "arches": {
                        arch: {
                            name: {"hash": _blake3(blob), "size": len(blob)}
                            for name, blob in files.items()
                        }
                    },
                }
            },
        },
        "binaries": {
            "current": "1.0.1",
            "releases": {
                "1.0.1": {
                    "date": "2030-01-01",
                    "deprecated": False,
                    "min_assets": asset_version,
                }
            },
        },
    }


def _make_release_channel_manifest(
    arch: str,
    files: dict[str, bytes],
    *,
    channel: str = "stable",
    revision: str = NEW_ASSET_VERSION,
    prefix: str = "",
) -> dict:
    """Build the release graph published at /assets/<channel>/manifest.json."""
    return {
        "version": "1.5.1",
        "channel": channel,
        "status": "current",
        "packages": [],
        "runtime": {
            "revision": revision,
            "status": "current",
            "architectures": [
                {
                    "architecture": arch,
                    "package_inventory_revision": revision,
                    "image_revision": revision,
                    "software": [],
                    "images": [
                        {
                            "kind": kind,
                            "name": name,
                            "url": f"{prefix}/runtime/releases/{channel}/{revision}/{arch}/{name}",
                            "bytes": len(blob),
                            "digest": {
                                "sha256": _sha256(blob),
                                "blake3": _blake3(blob),
                            },
                            "status": "current",
                        }
                        for kind, name, blob in (
                            ("kernel", "vmlinuz", files["vmlinuz"]),
                            ("initrd", "initrd.img", files["initrd.img"]),
                            ("rootfs", "rootfs.erofs", files["rootfs.erofs"]),
                        )
                    ],
                    "evidence": [],
                }
            ],
        },
    }


ASSET_CASES = {
    "asset-refresh": "new",
    "asset-release-graph": "runtime-graph",
    "asset-manifest-owned": "manifest-url",
    "asset-corrupt": "new-declared",
    "asset-incomplete": "new-incomplete",
    "asset-deprecated": "deprecated",
}
ASSET_MANIFEST = "/assets/stable/manifest.json"
EXPLICIT_ASSET_MANIFEST = "/channels/nightly/manifest.json"
EXPLICIT_BLOB_PATH = "/manifest-owned-assets"


def asset_case_files(scenario: str) -> dict[str, bytes]:
    prefix = ASSET_CASES[scenario]
    return {
        "vmlinuz": f"{prefix}-kernel".encode(),
        "initrd.img": f"{prefix}-initrd".encode(),
        "rootfs.erofs": f"{prefix}-rootfs".encode(),
    }


def asset_documents(route: str) -> dict[str, dict[str, bytes]]:
    """Build the immutable manifest and the small, digest-bound fixture blobs."""
    documents: dict[str, dict[str, bytes]] = {}
    for arch in ("x86_64", "arm64"):
        for scenario in ASSET_CASES:
            name = f"{scenario}/{arch}"
            files = asset_case_files(scenario)
            release_dir = f"/assets/releases/{NEW_ASSET_VERSION}"
            blobs = {f"{release_dir}/{arch}-{basename}": blob for basename, blob in files.items()}
            manifest = _make_manifest(arch, files, NEW_ASSET_VERSION)
            path = ASSET_MANIFEST
            if scenario == "asset-release-graph":
                manifest = _make_release_channel_manifest(arch, files, prefix=f"{route}/{name}")
                release_dir = f"/runtime/releases/stable/{NEW_ASSET_VERSION}/{arch}"
                blobs = {f"{release_dir}/{basename}": blob for basename, blob in files.items()}
            elif scenario == "asset-manifest-owned":
                path = EXPLICIT_ASSET_MANIFEST
                manifest["asset_base"] = f"{PREVIEW_ARTIFACT_BASE}{EXPLICIT_BLOB_PATH}/{{asset_version}}"
                blobs = {}
            elif scenario == "asset-corrupt":
                bad_kernel = b"bad-declared-kernel"
                assert len(bad_kernel) == len(files["vmlinuz"])
                blobs[f"{release_dir}/{arch}-vmlinuz"] = bad_kernel
            elif scenario == "asset-incomplete":
                del manifest["assets"]["releases"][NEW_ASSET_VERSION]["arches"][arch]["rootfs.erofs"]
                del blobs[f"{release_dir}/{arch}-rootfs.erofs"]
            elif scenario == "asset-deprecated":
                release = manifest["assets"]["releases"][NEW_ASSET_VERSION]
                release["deprecated"] = True
                release["deprecated_date"] = "2030-01-03"
                # The loopback recorder also detects a download attempted before
                # the deprecated release has been refused.
                manifest["asset_base"] = f"{PREVIEW_ARTIFACT_BASE}/deprecated-assets/{{asset_version}}"
                blobs = {}
            documents[name] = {path: json.dumps(manifest).encode(), **blobs}
        documents[f"asset-missing/{arch}"] = {}
    return documents
