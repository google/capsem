"""Refuse publication when GHCR and the application catalog disagree."""
from __future__ import annotations

import argparse
import functools
import json
import subprocess
import urllib.parse
from collections.abc import Mapping
from collections.abc import Set as AbstractSet
from pathlib import Path

from images.ci.catalog import descriptions

SUPPORTED_PLATFORMS = frozenset({'linux/amd64', 'linux/arm64'})
# Explicit non-product repositories: the shared base, catalog OCI artifact,
# and test-only fixture. Admitting capsem-debug through the default product
# catalog would violate tests/images/test_image_ci.py DEBUG_IMAGE_RATIONALE.
INFRASTRUCTURE = {'base', 'catalog', 'capsem-debug'}


def coverage_errors(document, repositories, published, expected, failed=frozenset()) -> list[str]:
    """Every disagreement between the catalog and GHCR.

    `failed` names the images this run could not publish. They may still lack
    an entry or a second platform: that is the state their failure left, and it
    must not hold back the images that did publish. What the catalog does list
    for them is checked like any other reference.
    """
    entries = document['entries']
    errors = []
    for name in sorted(repositories - set(entries) - failed):
        errors.append(f'GHCR workload repository absent from catalog: {name}')
    for name in sorted(set(entries) - repositories):
        errors.append(f'catalog image absent from GHCR repositories: {name}')
    for name in sorted(expected - set(entries) - failed):
        errors.append(f'official source image absent from catalog: {name}')
    for name, entry in sorted(entries.items()):
        versions = entry['versions']
        if not versions:
            errors.append(f'{name}: catalog contains no versions')
            continue
        if name not in failed and set(versions[-1]['platforms']) != SUPPORTED_PLATFORMS:
            errors.append(f'{name}: current version must support amd64 and arm64')
        for version in versions:
            reference = version['image']
            if reference.split('@')[0].rsplit('/', 1)[-1] != name:
                errors.append(f'{name}: catalog version names another repository: {reference}')
            actual = published.get(reference)
            if actual is None:
                errors.append(f'{name}: referenced GHCR manifest unreadable: {reference}')
            elif set(version['platforms']) != set(actual):
                errors.append(f'{name}: catalog platforms {sorted(version["platforms"])} differ from GHCR {sorted(actual)}: {reference}')
    return errors


def _json(*argv):
    result = subprocess.run(argv, check=False, capture_output=True, text=True, timeout=60)
    if result.returncode:
        raise RuntimeError(f'{" ".join(argv)} failed: {result.stderr.strip() or result.stdout.strip()}')
    return json.loads(result.stdout)


def repositories(registry: str, names: AbstractSet[str]) -> set[str]:
    """Which of `names` exist in GHCR.

    Each is looked up on its own: GitHub refuses to list an organization's
    packages for a workflow token (HTTP 400). Only the images workflow writes
    here, from a matrix the citadel holds equal to the source images, so a
    repository outside `names` can only be a retired image.
    """
    host, owner, prefix = registry.split('/', 2)
    if host != 'ghcr.io':
        raise ValueError('this audit inventories GHCR through the GitHub Packages API')
    return {name for name in names if _package_exists(owner, f'{prefix}/{name}')}


def _package_exists(owner: str, package: str) -> bool:
    path = f'/orgs/{owner}/packages/container/{urllib.parse.quote(package, safe="")}'
    try:
        _json('gh', 'api', path)
    except RuntimeError as error:
        if '(HTTP 404)' in str(error):
            return False
        raise
    return True


@functools.cache
def platforms(reference: str) -> frozenset[str]:
    document = _json('oras', 'manifest', 'fetch', reference)
    repository = reference.split('@')[0]
    if 'manifests' in document:
        found = set()
        for child in document['manifests']:
            declared = child.get('platform', {})
            if declared.get('os') == 'unknown':  # OCI attestations are not workloads.
                continue
            actual = platforms(repository + '@' + child['digest'])
            if declared and actual != {declared.get('os', '') + '/' + declared.get('architecture', '')}:
                raise ValueError(f'{reference}: index platform differs from child config')
            found.update(actual)
        return frozenset(found)
    config = _json('oras', 'blob', 'fetch', '--output', '-', repository + '@' + document['config']['digest'])
    return frozenset({config['os'] + '/' + config['architecture']})


def unpublished(records: Path) -> set[str]:
    """Official images this run failed to index; none for a metadata refresh,
    which builds nothing and so leaves no records."""
    rows = [json.loads(path.read_text()) for path in records.glob('*.json')]
    if not rows:
        return set()
    return set(descriptions()) - {row['image'] for row in rows if row['kind'] == 'index'}


def audit(document: Mapping, registry: str, failed: AbstractSet[str] = frozenset()) -> list[str]:
    expected = set(descriptions())
    inventory = repositories(registry, expected | set(document['entries']))
    published = {}
    for entry in document['entries'].values():
        for version in entry['versions']:
            reference = version['image']
            if not reference.startswith(registry + '/') or '@sha256:' not in reference:
                raise ValueError(f'catalog reference is not pinned in {registry}: {reference}')
            published[reference] = platforms(reference)
    return coverage_errors(document, inventory, published, expected, failed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--catalog', required=True, type=Path)
    parser.add_argument('--registry', required=True)
    parser.add_argument('--records', required=True, type=Path)
    args = parser.parse_args()
    failed = unpublished(args.records)
    if failed:
        print(f'not published by this run, last good entry kept: {", ".join(sorted(failed))}')
    errors = audit(json.loads(args.catalog.read_text()), args.registry, failed)
    if errors:
        raise SystemExit('\n'.join(errors))
    print('GHCR and catalog agree on every workload image and platform')


if __name__ == '__main__':
    main()
