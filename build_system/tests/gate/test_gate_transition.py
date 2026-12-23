"""The installed public-to-candidate transition runs before any release (#280).

Three stable 0.6.4 qualifications failed one hosted run at a time on what
only an installed public release updating itself can show: a profile key 0.6.3
refuses, a rule 0.6.3 cannot reload, a ledger 0.6.4 would not open. These hold
that the local rehearsal replays that transition, with the release lane's own
script and inputs, in the disposable install container.
"""

from __future__ import annotations

import json
import shlex
from pathlib import Path

import pytest
from capsem_builder.gate import transition
from capsem_builder.gate.actions import Script
from capsem_builder.gate.config import for_root
from capsem_builder.gate.execution import Needs
from capsem_builder.gate.installfixture import PreviewInstallFixture
from capsem_builder.release.tools.fetch_release_artifacts import fetch_release_inputs
from capsem_builder.release.tools.release_fixture_server import FIXTURE_TLS_DIR_ENV
from capsem_builder.release.tools.verify_release_inputs import verify_release_inputs
from helpers.gate import RecordingRunner, built_command

PROJECT_ROOT = Path(__file__).resolve().parents[3]
CONFIG = for_root(PROJECT_ROOT)
COMMIT = "f" * 40


def test_just_test_replays_the_installed_transition_after_the_rehearsal() -> None:
    """Its own phase: the rehearsal stays a local cohort that fetches nothing."""
    labels = list(built_command(PROJECT_ROOT, "candidate")._describe().labels)
    order = [
        "rehearsal.package",
        "transition.before-packages",
        "transition.before-runtime",
        "transition.before-verify",
        "transition.installed",
        "recipes",
    ]
    positions = [labels.index(label) for label in order]
    assert positions == sorted(positions), dict(zip(order, positions, strict=True))


def test_the_before_state_is_fetched_over_the_release_egress() -> None:
    """The sandbox forbids a mid-run fetch; the egress is the sanctioned way out."""
    fetches = transition.fetch_before(CONFIG)[:2]
    for fetched in fetches:
        (action,) = fetched.actions
        assert isinstance(action, Script)
        assert Needs.NETWORK in fetched.needs
        rendered = action.render()
        assert rendered.endswith("[outside kernel sandbox]")
        assert CONFIG.package.default_manifest_url in rendered
        assert CONFIG.modules.transition.input_cache in rendered


def test_public_packages_may_precede_the_first_runtime(tmp_path: Path) -> None:
    """The deployed pre-0.7 graph has packages and profiles but no runtime yet."""
    manifest = tmp_path / "manifest.json"
    payload = json.dumps({
        "channel": "stable",
        "packages": [{"version": "0.6.6", "status": "current"}],
        "profiles": {"code": {"status": "current"}},
    }).encode()
    manifest.write_bytes(payload)
    (action,) = transition.fetch_before(CONFIG)[1].actions
    assert isinstance(action, Script)
    output = tmp_path / "before-runtime"
    report = fetch_release_inputs(
        manifest.as_uri(), "runtime", output,
        allow_empty_runtime="--allow-empty-runtime" in action.render().split(),
        architecture=CONFIG.host_arch().name,
    )
    assert report["artifacts"] == []
    assert report["allow_empty_runtime"] is True
    assert (output / "manifest.json").read_bytes() == payload
    verify_release_inputs(output)
    # Candidate/runtime consumers retain their strict default.
    with pytest.raises(ValueError, match="contains no runtime"):
        fetch_release_inputs(manifest.as_uri(), "runtime", tmp_path / "strict")


def test_empty_before_runtime_permission_keeps_malformed_runtime_fail_closed(tmp_path: Path) -> None:
    manifest = tmp_path / "manifest.json"
    manifest.write_text(json.dumps({"channel": "stable", "packages": [], "runtime": {}}))
    (action,) = transition.fetch_before(CONFIG)[1].actions
    assert isinstance(action, Script)
    with pytest.raises(ValueError, match="runtime has no architectures"):
        fetch_release_inputs(
            manifest.as_uri(), "runtime", tmp_path / "before-runtime",
            allow_empty_runtime="--allow-empty-runtime" in action.render().split(),
        )


def _gate(monkeypatch) -> tuple[transition.TransitionGate, list[tuple[str, dict]]]:
    shells: list[tuple[str, dict]] = []
    monkeypatch.setattr(
        transition.Docker,
        "shell",
        lambda self, container, command, **kwargs: shells.append((command, kwargs["env"])),
    )
    return transition.TransitionGate(RecordingRunner(PROJECT_ROOT), source_commit=COMMIT), shells


def test_the_glowup_gets_the_release_lanes_pairing(monkeypatch) -> None:
    gate, shells = _gate(monkeypatch)
    before = Path("/before/Capsem_0.6.3_amd64.deb")
    preview = "https://staging.release-eq7.pages.dev/qualification/test-fixture"
    gate._glowup(before, "/src/evidence", ("--replay-preview", "--preview-url", preview))

    ((command, env),) = shells
    pairing = CONFIG.modules.release_pairing
    channel = CONFIG.modules.rehearsal_channel
    assert env[pairing.channel] == env[pairing.baseline_channel] == channel
    assert env[pairing.transition] == "auto"
    assert env[pairing.before_manifest].endswith(
        f"{transition.RUNTIME}/{CONFIG.install.manifest_name}"
    )
    assert env[pairing.after_manifest].endswith(
        CONFIG.modules.rehearsal_after_manifest.format(channel=channel)
    )
    assert env[pairing.before_release_inputs].endswith(transition.RUNTIME)
    assert env[pairing.after_release_inputs].endswith(CONFIG.modules.rehearsal_inputs_dir)
    # 0.7 has no profiles: the glow-up takes neither a config root nor a profile policy.
    assert "--config-root" not in command and "--profile" not in command
    assert f'--before-package "{before}"' in command
    assert f"--source-commit {COMMIT}" in command
    assert '--evidence-dir "/src/evidence"' in command
    assert CONFIG.install.suite.glowup_script in command
    assert shlex.split(command)[-3:] == ["--replay-preview", "--preview-url", preview]


def test_a_first_release_has_nothing_to_update_from(monkeypatch, tmp_path) -> None:
    gate, shells = _gate(monkeypatch)
    gate._before = tmp_path
    monkeypatch.setattr(gate._container, "runtime_options", list)
    gate._container.boots_a_guest = True
    gate.run()
    assert shells == []


def test_a_checkout_without_https_leaves_the_update_to_the_release_lane(monkeypatch, tmp_path) -> None:
    gate, shells = _gate(monkeypatch)
    for name in (
        FIXTURE_TLS_DIR_ENV, CONFIG.install.preview.release_url, CONFIG.install.preview.release_socket
    ):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setattr(gate, "_before_package", lambda: tmp_path / "before.deb")
    monkeypatch.setattr(gate._container, "runtime_options", list)
    gate._container.boots_a_guest = True
    gate.run()
    assert shells == []


def test_transition_keeps_the_owned_preview_relay_alive_through_container_cleanup(monkeypatch, tmp_path) -> None:
    gate, _ = _gate(monkeypatch)
    package = tmp_path / "before.deb"
    preview_url = "https://1234abcd.release-eq7.pages.dev/qualification/test-fixture"
    monkeypatch.setenv(CONFIG.install.preview.release_url, preview_url)
    monkeypatch.delenv(CONFIG.install.preview.release_socket, raising=False)
    monkeypatch.setattr(gate, "_before_package", lambda: package)
    monkeypatch.setattr(gate._container, "runtime_options", list)
    monkeypatch.setattr(transition, "make_dir", lambda _path: None)
    monkeypatch.setattr(transition, "remove", lambda _path: None)
    gate._container.boots_a_guest = True
    observed: list[tuple[str, Path]] = []

    def record(phase: str) -> None:
        fixture = gate._container._release_fixture
        assert isinstance(fixture, PreviewInstallFixture)
        path = Path(fixture.socket.source)
        assert path.is_socket()
        observed.append((phase, path))

    def replay(before_package: Path, _evidence: str, arguments: tuple[str, ...]) -> None:
        assert before_package == package
        assert arguments == ("--replay-preview", "--preview-url", preview_url)
        record("replay")
        raise RuntimeError("stop after replay")

    monkeypatch.setattr(gate._container, "start", lambda *, options: record("start"))
    monkeypatch.setattr(gate._container, "return_paths", lambda: record("hand back"))
    monkeypatch.setattr(gate._container, "stop", lambda: record("stop"))
    monkeypatch.setattr(gate, "_glowup", replay)
    with pytest.raises(RuntimeError, match="stop after replay"):
        gate.run()
    assert [phase for phase, _ in observed] == ["start", "replay", "hand back", "stop"]
    assert len({path for _, path in observed}) == 1
    assert not observed[0][1].exists()


def test_glowup_uses_the_paths_mounted_from_a_shared_worktree_cache(monkeypatch, tmp_path) -> None:
    checkout = tmp_path / "worktree"
    shared = tmp_path / "shared"
    shared.mkdir()
    (checkout / "cache").mkdir(parents=True)
    (checkout / "cache" / "target").symlink_to(shared, target_is_directory=True)
    (checkout / "Cargo.toml").write_text('[workspace.package]\nversion = "0.7.3"\n')
    config = CONFIG.model_copy(update={"root": checkout})
    monkeypatch.setattr(transition.gate_config, "for_root", lambda _root: config)
    monkeypatch.setattr(transition.referenceimage, "inputs", lambda _config: ())
    monkeypatch.setattr(transition.referenceimage, "environment", lambda _config: {})
    gate, shells = _gate(monkeypatch)
    baseline = next(path for path in gate._container._inputs if path.name == "public-before")
    package = baseline / "packages" / f"Capsem_0.7.2_{config.host_arch().dpkg}.deb"
    package.parent.mkdir(parents=True)
    package.touch()

    before_package = gate._before_package()
    assert before_package is not None
    gate._glowup(before_package, "/src/evidence", ())

    ((command, env),) = shells
    arguments = shlex.split(command)
    mounts = gate._container._inputs
    pairing = config.modules.release_pairing
    assert Path(env[pairing.before_manifest]) == baseline / "runtime" / "manifest.json"
    assert Path(env[pairing.before_release_inputs]) == baseline / "runtime"
    assert Path(env[pairing.after_manifest]).parent in mounts
    assert Path(env[pairing.after_release_inputs]) in mounts
    assert Path(arguments[arguments.index("--before-package") + 1]) == package
    assert Path(arguments[arguments.index("--input-deb") + 1]).parent in mounts
    assets = Path(arguments[arguments.index("--assets-dir") + 1])
    assert assets == gate._content.root.resolve() / gate._content.assets_path
