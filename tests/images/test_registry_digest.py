"""A pushed digest is read once GHCR shows it, and only "not found" waits."""
import json
import os
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[2] / 'images/ci/digest.sh'
REFERENCE = 'ghcr.io/google/capsem/app:key'
DIGEST = 'sha256:' + '1' * 64


def read(tmp_path, answers, wait='60'):
    """Run the script against an `oras` that gives `answers`, then the digest."""
    calls = tmp_path / 'calls'
    calls.write_text('')
    (tmp_path / 'answers').write_text('\n'.join(answers) + '\n')
    fakes = {
        'oras': f'''#!/bin/sh
echo x >> {calls}
answer="$(sed -n "$(wc -l < {calls} | tr -d ' ')p" {tmp_path}/answers)"
if [ -n "$answer" ]; then echo "$answer" >&2; exit 1; fi
printf '%s' '{json.dumps({"digest": DIGEST})}'
''',
        'sleep': '#!/bin/sh\n',
    }
    for name, body in fakes.items():
        (tmp_path / name).write_text(body)
        (tmp_path / name).chmod(0o755)
    environment = {**os.environ, 'PATH': f'{tmp_path}{os.pathsep}{os.environ["PATH"]}', 'WAIT_SECONDS': wait}
    return subprocess.run(['sh', str(SCRIPT), REFERENCE], env=environment, capture_output=True, text=True, timeout=30, check=False)


@pytest.mark.parametrize('answers', [[], ['Error: not found', 'Error: not found']])
def test_the_digest_is_printed_once_the_registry_shows_the_push(tmp_path, answers):
    result = read(tmp_path, answers)
    assert (result.returncode, result.stdout.strip()) == (0, DIGEST), result.stderr


def test_a_push_that_never_appears_fails(tmp_path):
    result = read(tmp_path, ['Error: not found'] * 9, wait='10')
    assert result.returncode != 0
    assert 'still not found' in result.stderr


def test_another_registry_error_is_not_waited_out(tmp_path):
    result = read(tmp_path, ['Error: denied'] * 9)
    assert result.returncode != 0
    assert not result.stdout.strip()
