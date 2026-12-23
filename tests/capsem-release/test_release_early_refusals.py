"""What a release already knows it will be refused for, it is refused for first."""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

import pytest
from capsem_builder.release.tools import rehearse_runtime_authoring as REHEARSE
from helpers.workflow_contract import workflow_job, workflow_step

ROOT = Path(__file__).resolve().parents[2]
BINARY = ROOT / ".github/workflows/release.yaml"
RUNTIME = ROOT / ".github/workflows/release-assets.yaml"
VERSION_STEP = "Require the version and its tag to name this source"


def _git(repository: Path, *argv: str) -> str:
    identity = ("-c", "user.name=t", "-c", "user.email=t@example.invalid")
    return subprocess.run(
        ("git", "-C", str(repository), *identity, *argv), check=True, capture_output=True, text=True
    ).stdout.strip()


def _check_version(repository: Path, *, tag: str, source: str, publish: bool) -> int:
    step = workflow_step(BINARY, "source-identity", VERSION_STEP)
    return subprocess.run(
        ("bash", "-e", "-c", step["run"]),
        cwd=repository,
        env={
            "PATH": os.environ["PATH"],
            "RELEASE_TAG": tag,
            "SOURCE_COMMIT": source,
            "PUBLISH": "true" if publish else "false",
        },
        check=False,
    ).returncode


def test_the_binary_lane_refuses_a_mismatched_version_before_building(tmp_path: Path) -> None:
    _git(tmp_path, "init", "-q")
    (tmp_path / "Cargo.toml").write_text('[workspace.package]\nversion = "0.8.0"\n')
    _git(tmp_path, "add", "Cargo.toml")
    _git(tmp_path, "commit", "-qm", "one")
    first = _git(tmp_path, "rev-parse", "HEAD")
    _git(tmp_path, "tag", "-a", "v0.8.0", "-m", "Capsem 0.8.0")
    _git(tmp_path, "commit", "-qm", "two", "--allow-empty")
    second = _git(tmp_path, "rev-parse", "HEAD")

    assert _check_version(tmp_path, tag="v0.8.0", source=first, publish=True) == 0
    assert _check_version(tmp_path, tag="v0.8.1", source=first, publish=True) != 0
    # The tag belongs to another commit: nothing may be published under it, but
    # nightly still rebuilds and qualifies that version without publishing it.
    assert _check_version(tmp_path, tag="v0.8.0", source=second, publish=True) != 0
    assert _check_version(tmp_path, tag="v0.8.0", source=second, publish=False) == 0


def test_every_binary_job_waits_for_the_source_identity() -> None:
    jobs = workflow_job(BINARY, "client-publication-prerequisites"), workflow_job(BINARY, "preflight")
    assert jobs[0]["needs"] == "source-identity"
    assert jobs[1]["needs"] == "runtime-preflight"


def test_the_runtime_lane_rehearses_its_authoring_before_the_images() -> None:
    names = [step.get("name") for step in workflow_job(RUNTIME, "resolve-current-binary")["steps"]]
    rehearsal = workflow_step(
        RUNTIME, "resolve-current-binary", "Rehearse authoring this release before building it"
    )
    assert "rehearse_runtime_authoring" in rehearsal["run"]
    assert names.index("Check whether this commit's runtime is already authored") < names.index(
        rehearsal["name"]
    )
    assert "resolve-current-binary" in workflow_job(RUNTIME, "build-assets")["needs"]
    # The real revision and identity, not invented ones.
    author = workflow_job(RUNTIME, "author-runtime-release")["env"]
    for name in ("PUBLICATION_IDENTITY", "RUNTIME_REVISION"):
        output = author[name].split(".outputs.")[1]
        assert rehearsal["env"][name].split(".outputs.")[1] == output


def test_the_rehearsal_runs_the_author_job_and_is_given_all_it_reads() -> None:
    steps = REHEARSE.candidate_steps(ROOT)
    assert [step["name"] for step in steps] == [
        "Generate asset manifest",
        "Build complete asset channel preview",
        "Author the runtime in the channel source manifest",
        "Stage and verify immutable runtime publication once",
    ]
    rehearsal = workflow_step(
        RUNTIME, "resolve-current-binary", "Rehearse authoring this release before building it"
    )
    given = set(rehearsal["env"]) | {"SOURCE_COMMIT", "ASSET_MANIFEST_URL"}
    assert REHEARSE.required_environment(ROOT, steps) <= given


def _prepared(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, run: str) -> Path:
    fixture = tmp_path / REHEARSE.FIXTURE
    fixture.parent.mkdir(parents=True)
    fixture.write_text((ROOT / REHEARSE.FIXTURE).read_text())
    source = tmp_path / REHEARSE.CHANNEL_SOURCE
    source.parent.mkdir(parents=True)
    source.write_text('{"version": "9.9.9"}')
    monkeypatch.setattr(REHEARSE, "candidate_steps", lambda _root: [{"name": "step", "run": run}])
    monkeypatch.setattr(REHEARSE, "required_environment", lambda _root, _steps: set())
    return tmp_path


def test_the_rehearsal_sees_real_inputs_and_leaves_no_stand_in(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    root = _prepared(
        tmp_path,
        monkeypatch,
        "test ! -e cache/target/assets/manifest.json\n"
        "test -s cache/target/assets/arm64/vmlinuz\n"
        "test -s cache/target/assets/x86_64/rootfs.erofs\n"
        "grep -q 9.9.9 cache/target/source-channel/manifest.json\n"
        "touch cache/target/runtime-release.json; echo a=b >> $GITHUB_OUTPUT",
    )
    REHEARSE.rehearse(root)
    assert [path for path in REHEARSE.OUTPUTS if (root / path).exists()] == []


def test_a_refused_rehearsal_stops_the_release_and_cleans_up(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    root = _prepared(tmp_path, monkeypatch, "false; true")
    monkeypatch.setattr(REHEARSE, "repository_root", lambda: root)
    assert REHEARSE.main() == 1
    assert "authoring this runtime would fail" in capsys.readouterr().err
    assert [path for path in REHEARSE.OUTPUTS if (root / path).exists()] == []


def test_the_rehearsal_never_overwrites_a_built_runtime(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    root = _prepared(tmp_path, monkeypatch, "true")
    built = root / REHEARSE.ASSETS / "arm64/vmlinuz"
    built.parent.mkdir(parents=True)
    built.write_text("real")
    with pytest.raises(ValueError, match="refusing to overwrite"):
        REHEARSE.rehearse(root)
    assert built.read_text() == "real"
