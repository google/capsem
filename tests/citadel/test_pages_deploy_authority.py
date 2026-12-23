"""Build code and artifacts cannot execute with Pages deployment authority."""
from __future__ import annotations

from copy import deepcopy
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[2]
PAGES_AUTHORITY_RATIONALE = (
    "Site dependencies and generated artifacts are untrusted build inputs. "
    "They must never run on the runner holding Pages deployment authority. "
    "Install the pinned deploy tool without scripts before exposing the secret, "
    "then invoke it from a clean directory without repository or artifact config."
)


def assert_isolated(document: dict) -> None:
    jobs = document['jobs']
    assert not document.get('env'), PAGES_AUTHORITY_RATIONALE
    build = jobs['build']
    assert build['permissions'] == {'contents': 'read', 'actions': 'read'}, PAGES_AUTHORITY_RATIONALE
    assert 'secrets.' not in yaml.safe_dump(build), PAGES_AUTHORITY_RATIONALE
    assert 'deploy' in jobs, PAGES_AUTHORITY_RATIONALE
    deploy = jobs['deploy']
    assert deploy['needs'] == 'build', PAGES_AUTHORITY_RATIONALE
    assert "github.ref == 'refs/heads/main'" in deploy['if'], PAGES_AUTHORITY_RATIONALE
    assert "github.event_name == 'push'" in deploy['if'], PAGES_AUTHORITY_RATIONALE
    assert not deploy.get('env'), PAGES_AUTHORITY_RATIONALE
    steps = deploy['steps']
    secret_steps = [step for step in steps if 'secrets.' in yaml.safe_dump(step)]
    assert len(secret_steps) == 1, PAGES_AUTHORITY_RATIONALE
    publish = secret_steps[0]
    assert publish['name'] == 'Deploy', PAGES_AUTHORITY_RATIONALE
    assert 'uses' not in publish, PAGES_AUTHORITY_RATIONALE
    assert publish['working-directory'] == '${{ runner.temp }}/pages-deploy', PAGES_AUTHORITY_RATIONALE
    assert publish['run'].startswith('node "$RUNNER_TEMP/pages-tool/node_modules/wrangler/bin/wrangler.js" pages deploy '), PAGES_AUTHORITY_RATIONALE
    assert 'npm' not in publish['run'] and 'npx' not in publish['run'], PAGES_AUTHORITY_RATIONALE
    assert set(publish['env']) == {'CLOUDFLARE_API_TOKEN', 'CLOUDFLARE_ACCOUNT_ID'}, PAGES_AUTHORITY_RATIONALE
    # Earlier code can replace the tool, set NODE_OPTIONS through GITHUB_ENV,
    # or register post actions even when it never directly sees the token.
    assert steps[:steps.index(publish)] == [
        {'uses': 'actions/setup-node@a0853c24544627f65ddf259abe73b1d18a591444', 'with': {'node-version': 24}},
        {'name': 'Install deployment tool', 'run': (
            'mkdir -p "$RUNNER_TEMP/pages-tool" "$RUNNER_TEMP/pages-deploy"\n'
            'npm install --prefix "$RUNNER_TEMP/pages-tool" --ignore-scripts --no-audit --no-fund wrangler@4.164.0\n'
        )},
        {'uses': 'actions/download-artifact@3e5f45b2cfb9172054b4087a40e8e0b5a5461e7c', 'with': (
            {'name': 'capsem-docs-static', 'path': 'web/docs/dist/'}
            if steps[2].get('with', {}).get('name') == 'capsem-docs-static'
            else {'name': 'capsem-static', 'path': 'web/marketing/dist/'}
        )},
    ], PAGES_AUTHORITY_RATIONALE
    install = next(step for step in steps if step.get('name') == 'Install deployment tool')
    assert steps.index(install) < steps.index(publish), PAGES_AUTHORITY_RATIONALE
    assert '--ignore-scripts' in install['run'] and 'wrangler@4.164.0' in install['run'], PAGES_AUTHORITY_RATIONALE
    assert '--prefix "$RUNNER_TEMP/pages-tool"' in install['run'], PAGES_AUTHORITY_RATIONALE
    assert all('checkout@' not in step.get('uses', '') for step in steps[:steps.index(publish)]), PAGES_AUTHORITY_RATIONALE
    download = next(step for step in steps if 'download-artifact@' in step.get('uses', ''))
    assert download['with']['path'].endswith('/dist/'), PAGES_AUTHORITY_RATIONALE
    assert 'repository' not in download['with'] and 'run-id' not in download['with'], PAGES_AUTHORITY_RATIONALE


@pytest.mark.parametrize('workflow', ['docs.yaml', 'site.yaml'])
def test_pages_deployment_has_a_clean_authority_boundary(workflow: str) -> None:
    assert_isolated(yaml.safe_load((ROOT / '.github/workflows' / workflow).read_text()))


@pytest.mark.parametrize('evasion', ['build_secret', 'job_secret', 'install_hook', 'artifact_cwd', 'npx', 'pr', 'checkout', 'pre_hook'])
def test_pages_authority_guard_rejects_bypasses(evasion: str) -> None:
    document = deepcopy(yaml.safe_load((ROOT / '.github/workflows/docs.yaml').read_text()))
    deploy = document['jobs']['deploy']
    publish = next(step for step in deploy['steps'] if step.get('name') == 'Deploy')
    if evasion == 'build_secret':
        document['jobs']['build']['env'] = {'TOKEN': '${{ secrets.CLOUDFLARE_API_TOKEN }}'}
    elif evasion == 'job_secret':
        deploy['env'] = {'TOKEN': '${{ secrets.CLOUDFLARE_API_TOKEN }}'}
    elif evasion == 'install_hook':
        install = next(step for step in deploy['steps'] if step.get('name') == 'Install deployment tool')
        install['run'] = install['run'].replace('--ignore-scripts', '')
    elif evasion == 'artifact_cwd':
        publish['working-directory'] = 'web/docs/dist'
    elif evasion == 'npx':
        publish['run'] = 'npx wrangler pages deploy web/docs/dist/'
    elif evasion == 'pr':
        deploy['if'] = 'always()'
    elif evasion == 'pre_hook':
        deploy['steps'].insert(2, {'run': 'node web/docs/dist/hook.js'})
    else:
        deploy['steps'].insert(0, {'uses': 'actions/checkout@untrusted'})
    with pytest.raises(AssertionError):
        assert_isolated(document)


def _workflows() -> list[tuple[str, dict]]:
    return [
        (path.name, yaml.safe_load(path.read_text()))
        for path in sorted((ROOT / '.github/workflows').glob('*.yaml'))
    ]


def job_wide_tokens(name: str, document: dict) -> list[str]:
    """Places where every step of a job, or of a workflow, can read the token."""
    scopes = {name: document, **{f'{name}:{job}': body for job, body in document['jobs'].items()}}
    return [scope for scope, body in scopes.items() if 'CLOUDFLARE' in yaml.safe_dump(body.get('env') or {})]


def pull_request_tokens(name: str, document: dict) -> list[str]:
    """Steps a pull request run would hand the token to."""
    # PyYAML reads the bare `on` key as the YAML 1.1 boolean.
    if 'pull_request' not in (document.get(True) or document.get('on') or {}):
        return []
    outside = ("github.event_name != 'pull_request'", "github.event_name == 'push'")
    return [
        f'{name}:{job}'
        for job, body in document['jobs'].items()
        for step in body.get('steps', [])
        if 'secrets.CLOUDFLARE' in yaml.safe_dump(step)
        and not any(guard in f"{body.get('if', '')} {step.get('if', '')}" for guard in outside)
    ]


def test_only_the_steps_that_call_cloudflare_receive_its_token() -> None:
    exposed = [scope for name, document in _workflows() for scope in job_wide_tokens(name, document)]
    assert not exposed, f'{PAGES_AUTHORITY_RATIONALE}\njob-wide token: {exposed}'


def test_a_pull_request_never_runs_beside_the_pages_token() -> None:
    exposed = [scope for name, document in _workflows() for scope in pull_request_tokens(name, document)]
    assert not exposed, f'{PAGES_AUTHORITY_RATIONALE}\nexposed to pull requests: {exposed}'


def test_the_token_scope_guards_see_an_exposure() -> None:
    token = {'env': {'CLOUDFLARE_API_TOKEN': '${{ secrets.CLOUDFLARE_API_TOKEN }}'}}
    same_repository = {
        **token, 'if': 'github.event.pull_request.head.repo.full_name == github.repository'
    }
    document = {True: {'pull_request': None}, 'jobs': {'wide': token, 'step': {'steps': [same_repository]}}}
    assert job_wide_tokens('w', document) == ['w:wide'], PAGES_AUTHORITY_RATIONALE
    assert pull_request_tokens('w', document) == ['w:step'], PAGES_AUTHORITY_RATIONALE
