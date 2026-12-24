"""The live publication audit compares both directions, including platforms."""
import copy

import pytest

from images.ci.registry_catalog import coverage_errors

REGISTRY = 'ghcr.io/google/capsem'
PLATFORMS = {'linux/amd64', 'linux/arm64'}
REF = REGISTRY + '/app@sha256:' + '1' * 64


def state():
    document = {'entries': {'app': {'versions': [{'image': REF, 'platforms': sorted(PLATFORMS)}]}}}
    return document, {'app'}, {REF: PLATFORMS}


def test_matching_registry_and_catalog():
    document, repositories, published = state()
    assert coverage_errors(document, repositories, published, {'app'}) == []


@pytest.mark.parametrize('defect', ['registry orphan', 'catalog ghost', 'missing manifest', 'missing amd64', 'missing arm64', 'unlisted platform', 'source omission', 'wrong repository'])
def test_mismatches_fail(defect):
    document, repositories, published = copy.deepcopy(state())
    expected = {'app'}
    if defect == 'registry orphan':
        repositories.add('orphan')
    elif defect == 'catalog ghost':
        repositories.clear()
    elif defect == 'missing manifest':
        published[REF] = None
    elif defect.startswith('missing '):
        published[REF] = PLATFORMS - {'linux/' + defect.split()[1]}
    elif defect == 'unlisted platform':
        published[REF] = PLATFORMS | {'linux/riscv64'}
    elif defect == 'wrong repository':
        other = REF.replace('/app@', '/another@')
        document['entries']['app']['versions'][0]['image'] = other
        published[other] = PLATFORMS
    else:
        expected.add('new-app')
    assert coverage_errors(document, repositories, published, expected), defect


def test_an_old_single_arch_version_is_retained_but_the_current_version_must_support_both():
    document, repositories, published = state()
    document['entries']['app']['versions'][0]['platforms'] = ['linux/arm64']
    published[REF] = {'linux/arm64'}
    assert coverage_errors(document, repositories, published, {'app'})
    newer = REF[:-64] + '2' * 64
    document['entries']['app']['versions'].append({'image': newer, 'platforms': sorted(PLATFORMS)})
    published[newer] = PLATFORMS
    assert coverage_errors(document, repositories, published, {'app'}) == []


def test_index_claims_are_checked_against_the_real_child_configuration(monkeypatch):
    from images.ci import registry_catalog as audit

    child = REGISTRY + '/app@sha256:' + '2' * 64
    config = REGISTRY + '/app@sha256:' + '3' * 64
    documents = {
        REF: {'manifests': [{'digest': child.split('@')[1], 'platform': {'os': 'linux', 'architecture': 'amd64'}}]},
        child: {'config': {'digest': config.split('@')[1]}},
        config: {'os': 'linux', 'architecture': 'arm64'},
    }
    monkeypatch.setattr(audit, '_json', lambda *argv: documents[argv[-1]])
    audit.platforms.cache_clear()
    try:
        with pytest.raises(ValueError, match='index platform differs from child config'):
            audit.platforms(REF)
    finally:
        audit.platforms.cache_clear()


def test_a_failed_image_does_not_hold_back_the_others(tmp_path):
    """Stable's catalog has a desktop image with arm64 alone and lacks another."""
    from images.ci import registry_catalog as audit

    document, repositories, published = state()
    desktop = REGISTRY + '/claude-desktop@sha256:' + '5' * 64
    document['entries']['claude-desktop'] = {'versions': [{'image': desktop, 'platforms': ['linux/arm64']}]}
    published[desktop] = {'linux/arm64'}
    repositories |= {'claude-desktop', 'antigravity-desktop'}
    expected = {'app', 'claude-desktop', 'antigravity-desktop'}
    failed = expected - {'app'}
    assert len(coverage_errors(document, repositories, published, expected)) == 3
    assert coverage_errors(document, repositories, published, expected, failed) == []
    # A reference the catalog still lists must resolve, whoever failed.
    published[desktop] = None
    assert coverage_errors(document, repositories, published, expected, failed)
    published[desktop] = {'linux/arm64'}
    assert coverage_errors(document, repositories, published, expected, {'antigravity-desktop'})

    assert audit.unpublished(tmp_path) == set(), 'a metadata refresh excuses nothing'
    (tmp_path / 'a.json').write_text('{"kind": "index", "image": "agy"}')
    (tmp_path / 'b.json').write_text('{"kind": "platform", "image": "dev"}')
    assert audit.unpublished(tmp_path) == set(audit.descriptions()) - {'agy'}


def test_the_inventory_asks_for_each_image_and_only_not_found_means_absent(monkeypatch):
    from images.ci import registry_catalog as audit

    asked = []

    def answer(refusal):
        def run(*argv):
            asked.append(argv[-1])
            if argv[-1].endswith('gone'):
                raise RuntimeError(refusal)
            return {}
        return run

    monkeypatch.setattr(audit, '_json', answer('gh: Package not found. (HTTP 404)'))
    assert audit.repositories(REGISTRY, {'app', 'gone'}) == {'app'}
    assert sorted(asked) == [f'/orgs/google/packages/container/capsem%2F{name}' for name in ('app', 'gone')]
    monkeypatch.setattr(audit, '_json', answer('gh: Invalid argument. (HTTP 400)'))
    with pytest.raises(RuntimeError, match='HTTP 400'):
        audit.repositories(REGISTRY, {'app', 'gone'})


def test_a_refused_registry_call_says_why():
    from images.ci import registry_catalog as audit

    with pytest.raises(RuntimeError, match='the reason'):
        audit._json('sh', '-c', 'echo the reason >&2; exit 1')
