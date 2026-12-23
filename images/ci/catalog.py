"""The official image catalog: what this run published, appended to what came before.

Each build leg of the publication workflow leaves a record: one per image and
architecture (its manifest, OBOM and EROFS digests) and one per image (its
multi-architecture index). This turns the records of the images that were
rebuilt into catalog versions and appends them to the previous catalog.

Appending is the contract. A runtime may pin any digest a catalog ever
listed, so a version is never dropped or rewritten -- a rebuild of the same
inputs is a new version beside the old one, not a replacement.

The catalog layer preserves its existing schema. A separate OCI config blob
holds publisher-declared software versions keyed by immutable image reference.

Prints `true` when the catalog or its version metadata changed.
"""

from __future__ import annotations

import argparse
import copy
import datetime
import json
import re
import sys
import tomllib
from collections.abc import Iterable, Mapping, Sequence
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
DESCRIPTIONS = ROOT / "images" / "catalog.toml"
SCHEMA_VERSION = 1
#: The runtime contract every image built here satisfies: user `capsem`
#: (uid 1000), the workspace at /workspace, and the agent on PATH.
CONTRACT = 1
DIGEST = re.compile(r"^sha256:[0-9a-f]{64}$")
SEMVER = re.compile(
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?"
    r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
)


class CatalogError(ValueError):
    """The records or the previous catalog cannot be published as given."""


def descriptions(path: Path = DESCRIPTIONS) -> dict[str, str]:
    images = tomllib.loads(path.read_text(encoding="utf-8"))["images"]
    return {name: entry["description"] for name, entry in images.items()}


def surfaces(path: Path = DESCRIPTIONS) -> dict[str, str]:
    images = tomllib.loads(path.read_text(encoding="utf-8"))["images"]
    result = {name: entry["surface"] for name, entry in images.items()}
    if any(surface not in {"terminal", "xpra"} for surface in result.values()):
        raise CatalogError("image surface must be terminal or xpra")
    return result


METADATA_FIELDS = ("display_name", "publisher", "url", "icon", "category", "interfaces")


def metadata(path: Path = DESCRIPTIONS) -> dict[str, dict[str, Any]]:
    images = tomllib.loads(path.read_text(encoding="utf-8"))["images"]
    return {name: {key: entry[key] for key in METADATA_FIELDS if key in entry}
            for name, entry in images.items()}


def _digest(record: Mapping[str, Any], field: str) -> str:
    value = record.get(field)
    if not isinstance(value, str) or not DIGEST.match(value):
        raise CatalogError(f"record {dict(record)} has no sha256 {field} digest")
    return value


def _validate_software_version(value: object) -> str:
    match = SEMVER.fullmatch(value) if isinstance(value, str) and len(value) <= 1024 else None
    if match is None or any(int(component) > 2**64 - 1 for component in match.groups()[:3]):
        raise CatalogError("invalid image software version")
    prerelease = match.group(4)
    if prerelease and any(part.isdigit() and len(part) > 1 and part.startswith("0") for part in prerelease.split(".")):
        raise CatalogError("invalid image software version")
    assert isinstance(value, str)
    return value


def _version_outputs(
    records: Iterable[Mapping[str, Any]], registry: str,
) -> tuple[dict[str, dict[str, Any]], dict[str, str]]:
    """Correlate each rebuilt index with its platform evidence and optional version."""
    indexes: dict[str, Mapping[str, Any]] = {}
    platforms: dict[str, list[Mapping[str, Any]]] = {}
    for record in records:
        if record.get("kind") == "index":
            if record["image"] in indexes:
                raise CatalogError(f"{record['image']} has two index records")
            indexes[record["image"]] = record
        elif record.get("kind") == "platform":
            platforms.setdefault(record["image"], []).append(record)
        else:
            raise CatalogError(f"record {dict(record)} is neither an index nor a platform")
    found: dict[str, dict[str, Any]] = {}
    software: dict[str, str] = {}
    for name, index in sorted(indexes.items()):
        legs = platforms.get(name, [])
        if not legs or {leg["key"] for leg in legs} != {index["key"]}:
            raise CatalogError(f"{name}: platform records do not match index key {index['key']}")
        if {bool(leg["built"]) for leg in legs} != {bool(index["built"])}:
            raise CatalogError(f"{name}: an architecture was rebuilt without its index")
        if not index["built"]:
            continue
        arches = sorted(leg["arch"] for leg in legs)
        if len(set(arches)) != len(arches):
            raise CatalogError(f"{name}: an architecture has two records")
        for leg in legs:
            # Only arm64 may publish without a VM boot, and only by saying so.
            allowed = ("passed", "not run") if leg["arch"] == "arm64" else ("passed",)
            if leg.get("vm_qualification") not in allowed:
                raise CatalogError(f"{name}: {leg['arch']} has no passing VM qualification")
        reference = f"{registry}/{name}@{_digest(index, 'digest')}"
        declared = legs[0].get("version")
        if any(leg.get("version") != declared for leg in legs):
            raise CatalogError(f"{name}: architectures disagree on the image software version")
        if declared is not None:
            software[reference] = _validate_software_version(declared)
        found[name] = {
            "image": reference,
            "platforms": [f"linux/{arch}" for arch in arches],
            "contract": CONTRACT,
            "obom": {leg["arch"]: _digest(leg, "obom") for leg in legs},
            "erofs": {leg["arch"]: _digest(leg, "erofs") for leg in legs},
            "evidence": {
                leg["arch"]: [{
                    "kind": "package_inventory",
                    "reference": f"{registry}/{name}@{_digest(leg, 'inventory')}",
                    "media_type": "application/vnd.capsem.package-inventory.v1+json",
                }] for leg in legs if "inventory" in leg
            },
        }
    # An image whose index was not published failed this run. It adds no
    # version, so its last good catalog entry stands beside the others' new ones.
    for name in sorted(set(platforms) - set(indexes)):
        print(f"{name}: no index this run; its catalog entry is unchanged", file=sys.stderr)
    return found, software


def versions(records: Iterable[Mapping[str, Any]], registry: str) -> dict[str, dict[str, Any]]:
    """One catalog row per rebuilt image, preserving the catalog layer schema."""
    return _version_outputs(records, registry)[0]


def merge_software_versions(
    previous: Mapping[str, Any] | None, new: Mapping[str, str], catalog: Mapping[str, Any],
) -> tuple[dict[str, Any], bool]:
    known = {
        row["image"] for entry in catalog["entries"].values() for row in entry["versions"]
    }
    merged: dict[str, str] = {}
    if previous is not None:
        if (
            not isinstance(previous, Mapping)
            or previous.keys() != {"schema_version", "versions"}
            or type(previous["schema_version"]) is not int
            or previous["schema_version"] != 1
            or not isinstance(previous["versions"], dict)
        ):
            raise CatalogError("invalid image software version metadata")
        for reference, label in previous["versions"].items():
            if reference not in known:
                raise CatalogError("image software version metadata refers to an unlisted image")
            merged[reference] = _validate_software_version(label)
    changed = False
    for reference, label in new.items():
        if reference not in known:
            raise CatalogError("image software version metadata refers to an unlisted image")
        if reference in merged and merged[reference] != label:
            raise CatalogError("image software version changed for an existing digest")
        changed |= reference not in merged
        merged[reference] = label
    return {"schema_version": 1, "versions": merged}, changed


def merge(
    previous: Mapping[str, Any] | None,
    *,
    channel: str,
    generated_at: str,
    described: Mapping[str, str],
    new: Mapping[str, Mapping[str, Any]],
    surfaces: Mapping[str, str] | None = None,
    metadata: Mapping[str, Mapping[str, Any]] | None = None,
) -> tuple[dict[str, Any], bool]:
    """The previous catalog with `new` appended; never drops or rewrites a version."""
    entries: dict[str, Any] = {}
    if previous is not None:
        if previous.get("schema_version") != SCHEMA_VERSION:
            raise CatalogError(f"previous catalog is not schema {SCHEMA_VERSION}")
        if previous.get("channel") != channel:
            raise CatalogError(
                f"previous catalog is channel {previous.get('channel')!r}, not {channel!r}"
            )
        entries = copy.deepcopy(dict(previous["entries"]))
    changed = False
    for name, version in sorted(new.items()):
        if name not in described:
            raise CatalogError(f"{name} has no description in {DESCRIPTIONS.name}")
        entry = entries.setdefault(name, {"description": described[name], "versions": []})
        if all(old["image"] != version["image"] for old in entry["versions"]):
            entry["versions"].append(dict(version))
            changed = True
    for name, entry in entries.items():
        description = described.get(name, entry["description"])
        changed |= entry["description"] != description
        entry["description"] = description
        if metadata is not None and name in metadata:
            for key in METADATA_FIELDS:
                value = metadata[name].get(key)
                changed |= entry.get(key) != value
                if value is None:
                    entry.pop(key, None)
                else:
                    entry[key] = copy.deepcopy(value)
        if surfaces is not None and name in surfaces:
            surface = surfaces[name]
            if surface not in {"terminal", "xpra"}:
                raise CatalogError(f"{name}: surface must be terminal or xpra")
            changed |= entry.get("surface") != surface
            entry["surface"] = surface
    catalog = {
        "schema_version": SCHEMA_VERSION,
        "channel": channel,
        "generated_at": generated_at,
        "entries": dict(sorted(entries.items())),
    }
    return catalog, changed


def main(argv: Sequence[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--channel", required=True, choices=("stable", "nightly"))
    parser.add_argument("--registry", required=True)
    parser.add_argument("--records", required=True, type=Path)
    parser.add_argument("--previous", type=Path)
    parser.add_argument("--previous-versions", type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--versions-out", required=True, type=Path)
    args = parser.parse_args(argv)
    records = [json.loads(path.read_text()) for path in sorted(args.records.glob("*.json"))]
    previous = None
    if args.previous is not None:
        previous = json.loads(args.previous.read_text())
    previous_versions = json.loads(args.previous_versions.read_text()) if args.previous_versions else None
    entries, software_versions = _version_outputs(records, args.registry)
    generated_at = datetime.datetime.now(datetime.UTC).strftime("%Y-%m-%dT%H:%M:%SZ")
    catalog, changed = merge(
        previous,
        channel=args.channel,
        generated_at=generated_at,
        described=descriptions(),
        new=entries,
        surfaces=surfaces(),
        metadata=metadata(),
    )
    version_metadata, version_changed = merge_software_versions(previous_versions, software_versions, catalog)
    for path, document in ((args.out, catalog), (args.versions_out, version_metadata)):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(document, indent=2, sort_keys=True) + "\n")
    print("true" if changed or version_changed else "false")


if __name__ == "__main__":
    main()
