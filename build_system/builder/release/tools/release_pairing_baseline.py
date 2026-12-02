"""Release-owned helpers for exact release transition baselines."""

from __future__ import annotations

import json
from pathlib import Path

from ... import crypto as hashlib


def _record(channel: str, route: str, manifest: Path, blake3: str) -> dict[str, object]:
    contents = manifest.read_bytes()
    return {
        "label": channel.replace("-", " ").title(),
        "manifests": [
            {
                "version": json.loads(contents).get("version", "1.0.0"),
                "status": "current",
                "url": route,
                "digest": {
                    "sha256": hashlib.sha256(contents).hexdigest(),
                    "blake3": blake3,
                },
            }
        ],
    }


def channel_catalog(manifests: dict[str, tuple[str, Path, str]]) -> dict[str, object]:
    """Build a digest-bound catalog from the supplied channel manifest routes."""
    return {
        "version": 1,
        "generated_at": "2030-01-01T00:00:00Z",
        "channels": {
            channel: _record(channel, route, manifest, blake3)
            for channel, (route, manifest, blake3) in manifests.items()
        },
    }


def exact_channel_catalog(
    *,
    baseline_channel: str,
    target_channel: str,
    before_route: str,
    before_manifest: Path,
    before_blake3: str,
    target_route: str,
    target_manifest: Path,
    target_blake3: str,
) -> dict[str, object]:
    """Describe the verified baseline and exact target without a mutable pointer."""
    return channel_catalog(
        {
            baseline_channel: (before_route, before_manifest, before_blake3),
            target_channel: (target_route, target_manifest, target_blake3),
        }
    )
