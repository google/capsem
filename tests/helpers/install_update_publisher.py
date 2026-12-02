"""Deterministic HTTPS publisher fixtures for native updater checks."""

from __future__ import annotations

import argparse
import hashlib
import json
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from urllib.parse import urlsplit

from blake3 import blake3
from capsem_builder.release.tools.staging_fixture_tunnel import preview_base

from .install_asset_fixtures import asset_documents
from .update_release import _release_graph_package, _serve_manifest_release

INSTALLED_RUNTIME = "2026.0627.8"
CANDIDATE_RUNTIME = "2030.0101.1"
CANDIDATE_BINARY = "99.99.99"
MANIFEST = "/assets/stable/manifest.json"
CORPORATE_MANIFEST = "/corp/assets/internal/manifest.json"
CATALOG = "/channels.json"
MACOS_PAYLOAD = b"verified macos package payload"
LINUX_PAYLOAD = b"verified linux package payload"
DECLARED_LINUX_PAYLOAD = b"declared linux package payload"
CORRUPT_LINUX_PAYLOAD = b"corrupt linux package payload"


def _json(document: dict) -> bytes:
    return json.dumps(document, sort_keys=True, separators=(",", ":")).encode()


def _digests(body: bytes) -> dict[str, str]:
    return {"sha256": hashlib.sha256(body).hexdigest(), "blake3": blake3(body).hexdigest()}


def release_graph(
    binary: str, runtime: str, *, channel: str = "stable", minimum: str = "0.0.0"
) -> dict:
    """Model the same public release shape on every supported native runner."""
    packages = [
        _release_graph_package(
            binary,
            {"name": name, "url": f"/packages/{name}", "size": 1, **_digests(b"package record")},
        )
        for name in (
            f"Capsem_{binary}_amd64.deb",
            f"Capsem_{binary}_arm64.deb",
            f"Capsem-{binary}-arm64.pkg",
        )
    ]
    architectures = []
    for architecture in ("x86_64", "arm64"):
        images = []
        for kind, name in (("kernel", "vmlinuz"), ("initrd", "initrd.img"), ("rootfs", "rootfs.erofs")):
            body = f"{architecture} {kind}".encode()
            images.append({
                "kind": kind,
                "name": name,
                "url": f"/runtime/{architecture}/{name}",
                "bytes": len(body),
                "digest": _digests(body),
                "status": "current",
            })
        architectures.append({
            "architecture": architecture,
            "package_inventory_revision": runtime,
            "image_revision": runtime,
            "images": images,
            "evidence": [],
            "software": [],
        })
    return {
        "version": "1.0.0",
        "channel": channel,
        "status": "current",
        "packages": packages,
        "runtime": {
            "revision": runtime,
            "status": "current",
            "min_capsem_version": minimum,
            "max_capsem_version": None,
            "architectures": architectures,
        },
    }


def _manifest(binary: str, runtime: str, *, channel: str = "stable", minimum: str = "0.0.0") -> bytes:
    return _json(release_graph(binary, runtime, channel=channel, minimum=minimum))


def _catalog(manifests: dict[str, bytes], route: str) -> bytes:
    return _json({
        "version": 1,
        "channels": {
            channel: {"manifests": [{
                "version": "1.0.0",
                "status": "current",
                "url": f"{route}/assets/{channel}/manifest.json",
                "digest": _digests(body),
            }]}
            for channel, body in manifests.items()
        },
    })


def _install_documents(route: str, *, corrupt: bool = False) -> dict[str, bytes]:
    graph = release_graph(CANDIDATE_BINARY, CANDIDATE_RUNTIME)
    artifacts = {}
    for package in graph["packages"]:
        is_linux = package["platform"] == "linux"
        declared = (DECLARED_LINUX_PAYLOAD if corrupt else LINUX_PAYLOAD) if is_linux else MACOS_PAYLOAD
        path = f"/packages/{package['name']}"
        package["url"] = f"{route}{path}"
        package["digest"] = _digests(declared)
        package["bytes"] = len(declared)
        artifacts[path] = CORRUPT_LINUX_PAYLOAD if corrupt and is_linux else declared
    return {MANIFEST: _json(graph), **artifacts}


def update_documents(route: str) -> dict[str, dict[str, bytes]]:
    """Build the exact documents used by each installed CLI scenario."""
    both = _manifest(CANDIDATE_BINARY, CANDIDATE_RUNTIME)
    stable = _manifest("99.99.98", CANDIDATE_RUNTIME)
    nightly = _manifest(CANDIDATE_BINARY, "2030.0101.2", channel="nightly")
    nightly_path = "/assets/nightly/manifest.json"
    downgrade = _manifest("0.0.1", INSTALLED_RUNTIME)
    return {
        "both": {MANIFEST: both},
        "binary-only": {MANIFEST: _manifest(CANDIDATE_BINARY, INSTALLED_RUNTIME)},
        "runtime-only": {MANIFEST: _manifest("0.0.0", CANDIDATE_RUNTIME)},
        "incompatible-runtime": {MANIFEST: _manifest("0.0.0", CANDIDATE_RUNTIME, minimum=CANDIDATE_BINARY)},
        "corporate": {CORPORATE_MANIFEST: both},
        "named-channels": {
            CATALOG: _catalog({"stable": stable, "nightly": nightly}, f"{route}/named-channels"),
            MANIFEST: stable,
            nightly_path: nightly,
        },
        "mismatched-manifest": {
            CATALOG: _catalog({"nightly": nightly}, f"{route}/mismatched-manifest"),
            nightly_path: _manifest("99.99.100", "2030.0101.3", channel="nightly"),
        },
        "downgrade": {
            CATALOG: _catalog({"stable": downgrade}, f"{route}/downgrade"),
            MANIFEST: downgrade,
        },
        "package-install": _install_documents(f"{route}/package-install"),
        "package-rejection": _install_documents(f"{route}/package-rejection", corrupt=True),
        **asset_documents(route),
    }


@contextmanager
def published_update(
    scenario: str, preview: str | None
) -> Iterator[tuple[str, dict[str, bytes], list[str] | None]]:
    if preview:
        yield f"{preview}/{scenario}", update_documents(urlsplit(preview).path)[scenario], None
        return
    documents = update_documents("")[scenario]
    prefixed = {f"/{scenario}{path}": body for path, body in documents.items()}
    with _serve_manifest_release(prefixed) as (host, requests):
        yield f"{host}/{scenario}", documents, requests


def write_publisher(root: Path, url: str) -> None:
    """Write only synthetic metadata for the existing staging preview."""
    documents = update_documents(preview_base(url).path)
    root.mkdir(parents=True)
    for scenario, files in documents.items():
        for relative, body in files.items():
            path = root / scenario / relative.lstrip("/")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(body)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--preview-url", required=True)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    write_publisher(args.output, args.preview_url)


if __name__ == "__main__":
    main()
