"""Read compiler volumes and BuildKit storage from one verbose Docker snapshot."""

from __future__ import annotations

import json

from .dockerformat import parse_size, timestamp
from .runtimeexec import CommandRunner
from .runtimemodels import DockerRuntimePolicy, ResourceKind, RuntimeCategory, RuntimeResource


def _build_bytes(build: RuntimeCategory | None, rows: object) -> int:
    """Match BuildKit's prune budget, which excludes layers shared with images."""
    if build is None:
        return 0
    # Summary and verbose inventory are separate snapshots. Charge the full
    # amount if Docker has incomplete records or the count changed mid-scan.
    if not isinstance(rows, list) or not rows or len(rows) != build.count:
        return build.logical_bytes
    private = 0
    for row in rows:
        if not isinstance(row, dict):
            return build.logical_bytes
        shared = str(row.get("Shared")).lower()
        if shared == "false":
            private += parse_size(str(row["Size"]))
        elif shared != "true":
            return build.logical_bytes
    return private


def inventory(
    policy: DockerRuntimePolicy, *, build: RuntimeCategory | None, runner: CommandRunner
) -> tuple[tuple[RuntimeResource, ...], int]:
    result = runner(
        (policy.command, "system", "df", "-v", "--format", "{{json .}}"),
        policy.timeout_seconds,
    )
    if result.returncode != 0:
        raise ValueError(result.stderr or "Docker volume inventory failed")
    raw = json.loads(result.stdout)
    volumes = raw.get("Volumes") or []
    resources = []
    for volume in volumes:
        name = str(volume["Name"])
        if not any(name.startswith(prefix) for prefix in policy.volume_prefixes):
            continue
        links = int(str(volume.get("Links", "0")))
        created = timestamp(str(volume.get("CreatedAt", "")))
        resources.append(
            RuntimeResource(
                kind=ResourceKind.VOLUME,
                identity=name,
                names=(name,),
                logical_bytes=parse_size(str(volume.get("Size", "0B"))),
                created_ns=created,
                last_used_ns=created,
                active=links > 0,
                owned=True,
                protected=links > 0,
            )
        )
    volumes_by_id = tuple(sorted(resources, key=lambda resource: resource.identity))
    return volumes_by_id, _build_bytes(build, raw.get("BuildCache"))
