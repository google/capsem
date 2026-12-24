"""A script's declared interpreter is its startup, with exact image arguments."""

from types import SimpleNamespace

import pytest

from tests.qualification import image_command
from tests.qualification.image_command import command_matches, npm_package


def test_a_script_launched_pid1_uses_the_bounded_header_read(monkeypatch):
    calls = []
    outputs = [
        "node\n/usr/local/bin/codex\n",
        "/usr/local/bin/codex\n",
        "#!/usr/bin/env node\n",
        "/usr/local/lib/node_modules/@openai/codex/bin/codex.js\n",
    ]

    def execute(client, vm_id, command):
        assert client == "client" and vm_id == "owned-vm"
        calls.append(command)
        return {"exit_code": 0, "stdout_text": outputs[len(calls) - 1]}

    monkeypatch.setattr(image_command, "workload_exec", execute)
    image_command.assert_image_command("client", "owned-vm", SimpleNamespace(command=["codex"]))
    assert calls == [
        "tr '\\0' '\\n' < /proc/1/cmdline",
        "command -v codex",
        "head -c 256 /usr/local/bin/codex",
        "readlink -f /usr/local/bin/codex",
    ]


@pytest.mark.parametrize(
    "command,resolved,header,actual",
    [
        (["sleep", "infinity"], "/usr/bin/sleep", "", ["sleep", "infinity"]),
        (["sleep", "infinity"], "/usr/bin/sleep", "", ["/usr/bin/sleep", "infinity"]),
        (
            ["codex"],
            "/usr/local/bin/codex",
            "#!/usr/bin/env node\n",
            ["node", "/usr/local/bin/codex"],
        ),
        (
            ["script", "a b"],
            "/app/script",
            "#!/usr/bin/python3 -O\n",
            ["/usr/bin/python3", "-O", "/app/script", "a b"],
        ),
        (
            ["script", "--run"],
            "/app/script",
            "#!/usr/bin/env -S python3 -O\n",
            ["python3", "-O", "/app/script", "--run"],
        ),
    ],
)
def test_the_command_or_its_own_interpreter_runs(command, resolved, header, actual):
    assert command_matches(command, resolved, header, actual)


@pytest.mark.parametrize(
    "actual",
    [
        ["bash"],
        ["node", "/other/codex"],
        ["python3", "/usr/local/bin/codex"],
        ["node", "/usr/local/bin/codex", "extra"],
        ["codex", "extra"],
    ],
)
def test_wrong_program_script_interpreter_or_arguments_do_not_qualify(actual):
    assert not command_matches(["codex"], "/usr/local/bin/codex", "#!/usr/bin/env node\n", actual)


CODEX = "/usr/local/lib/node_modules/@openai/codex"
NATIVE = f"{CODEX}/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex"


def test_an_npm_package_is_found_from_the_launcher_it_installs():
    assert npm_package(f"{CODEX}/bin/codex.js") == CODEX
    assert npm_package("/usr/lib/node_modules/tool/cli.js") == "/usr/lib/node_modules/tool"
    assert npm_package("/usr/bin/script") is None


@pytest.mark.parametrize(
    ("actual", "package", "matches"),
    [
        ([NATIVE, "--flag"], CODEX, True),
        ([NATIVE, "--flag"], None, False),
        ([NATIVE], CODEX, False),
        ([NATIVE, "--other"], CODEX, False),
        (["/tmp/codex", "--flag"], CODEX, False),
        ([f"{CODEX}/node_modules/../../evil/codex", "--flag"], CODEX, False),
        ([f"{CODEX}/node_modules/other/bin/sh", "--flag"], CODEX, False),
    ],
)
def test_a_node_launcher_may_become_only_its_own_packages_native_program(actual, package, matches):
    """Codex's launcher execs its platform binary, so PID 1 is no longer node."""
    header = "#!/usr/bin/env node\n"
    command = ["codex", "--flag"]
    assert command_matches(command, "/usr/local/bin/codex", header, actual, package) is matches


def test_an_env_option_or_an_empty_command_is_not_a_startup_substitute():
    assert not command_matches(
        ["script"],
        "/app/script",
        "#!/usr/bin/env -i python3\n",
        ["python3", "/app/script"],
    )
    assert not command_matches([], "", "", ["bash"])


@pytest.mark.parametrize(
    "command", [["/usr/local/bin/capsem-gui"], ["capsem-gui", "a b", "--example"]]
)
def test_shared_gui_launcher_delegates_exact_command_and_arguments_to_private_bus(command):
    assert command_matches(
        command,
        "/usr/local/bin/capsem-gui",
        "#!/bin/sh\n",
        ["dbus-run-session", "--", "/usr/local/bin/capsem-gui", *command[1:]],
    )


@pytest.mark.parametrize(
    "actual",
    [
        ["dbus-run-session", "--", "/other/capsem-gui"],
        ["dbus-run-session", "/usr/local/bin/capsem-gui"],
        ["dbus-run-session", "--", "/usr/local/bin/capsem-gui", "extra"],
        ["env", "dbus-run-session", "--", "/usr/local/bin/capsem-gui"],
        ["dbus-run-session", "--", "dbus-run-session", "--", "/usr/local/bin/capsem-gui"],
        ["/other/dbus-run-session", "--", "/usr/local/bin/capsem-gui"],
    ],
)
def test_gui_delegation_does_not_strip_arbitrary_prefixes_or_change_arguments(actual):
    assert not command_matches(
        ["/usr/local/bin/capsem-gui"], "/usr/local/bin/capsem-gui", "#!/bin/sh\n", actual
    )


@pytest.mark.parametrize(
    "command,resolved",
    [
        (["codex"], "/usr/local/bin/codex"),
        (["/other/capsem-gui"], "/other/capsem-gui"),
        (["/other/launcher"], "/usr/local/bin/capsem-gui"),
    ],
)
def test_dbus_is_not_a_generic_startup_wrapper(command, resolved):
    assert not command_matches(
        command, resolved, "#!/bin/sh\n", ["dbus-run-session", "--", resolved]
    )


def test_gui_delegation_preserves_missing_and_changed_configured_arguments():
    command = ["capsem-gui", "a b"]
    for arguments in ([], ["a", "b"], ["different"]):
        assert not command_matches(
            command,
            "/usr/local/bin/capsem-gui",
            "#!/bin/sh\n",
            ["dbus-run-session", "--", "/usr/local/bin/capsem-gui", *arguments],
        )


def test_a_program_that_is_replacing_itself_is_read_again(monkeypatch):
    outputs = ["", "codex\n"]
    monkeypatch.setattr(
        image_command, "workload_exec",
        lambda *_: {"exit_code": 0, "stdout_text": outputs.pop(0)},
    )
    image_command.assert_image_command("client", "owned-vm", SimpleNamespace(command=["codex"]))
    assert outputs == []


def test_a_command_that_never_appears_fails(monkeypatch):
    monkeypatch.setattr(
        image_command, "workload_exec", lambda *_: {"exit_code": 0, "stdout_text": ""},
    )
    with pytest.raises(AssertionError, match="never showed a command"):
        image_command.startup_arguments("client", "owned-vm", wait_seconds=0)
