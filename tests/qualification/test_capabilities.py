"""Capability groups: what an image's qualify.toml says it ships, proven.

A group runs only for an image that declares its capability, and then it is
required. Each uses the image's own binaries in its own workload; nothing is
installed for the test.
"""

import pytest
from helpers.image_session import WORKSPACE, workload_exec

pytestmark = pytest.mark.integration


@pytest.mark.capability("toolchain")
def test_toolchain_builds_and_runs_a_program(service, candidate, session):
    result = workload_exec(
        service.client(),
        session,
        f"cd {WORKSPACE} && printf 'int main(void){{return 42;}}\\n' > t.c && cc -o t t.c; ./t; echo $?; "
        "python3 -c 'print(6*7)'; node -e 'console.log(6*7)'",
    )
    assert result.get("exit_code") == 0, result
    assert result["stdout_text"].split() == ["42", "42", "42"], result


@pytest.mark.capability("ollama")
def test_ollama_serves_on_the_workload_loopback(service, candidate, session):
    result = workload_exec(
        service.client(),
        session,
        "(ollama serve >/tmp/ollama.log 2>&1 &); "
        "for _ in $(seq 1 60); do curl -fsS http://127.0.0.1:11434/api/version && exit 0; sleep 1; done; "
        "cat /tmp/ollama.log; exit 1",
        timeout=90,
    )
    assert result.get("exit_code") == 0, result
    assert '"version"' in result["stdout_text"], result


@pytest.mark.capability("user_installs")
def test_the_image_user_installs_and_runs_an_npm_tool(service, candidate, session):
    result = workload_exec(
        service.client(),
        session,
        f"mkdir -p {WORKSPACE}/tool && cd {WORKSPACE}/tool && "
        """printf '{"name":"probe-tool","version":"1.0.0","bin":"probe.js"}' > package.json && """
        """printf '#!/usr/bin/env node\nconsole.log("caf\\u00e9")\n' > probe.js && """
        "npm install --global --offline --no-audit --no-fund . >/dev/null && "
        "cd / && command -v probe-tool && probe-tool && locale charmap && command -v \"$EDITOR\"",
    )
    assert result.get("exit_code") == 0, result
    assert result["stdout_text"].splitlines() == [
        "/home/capsem/.local/bin/probe-tool",
        "caf\u00e9",
        "UTF-8",
        "/usr/local/bin/vim",
    ], result
