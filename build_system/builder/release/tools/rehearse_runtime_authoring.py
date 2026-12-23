"""Author a stand-in runtime with the release's own steps, before building one.

Authoring comes after half an hour of image builds, and what it rejects was
known before they started: a revision the builder does not record, a public
graph in a shape this source no longer accepts, a verdict the shell cannot read.
Four releases were lost there, each after building both architectures.

So the candidate-handling steps of `author-runtime-release` run first on
stand-in files, with this release's real revision, channel source and public
mirrors. They are read out of the workflow rather than repeated here: a
rehearsal of a copy proves the copy. It is an early warning and nothing else --
the real authoring still runs on the real images, and everything written here is
removed again so no later step can pick a stand-in up.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

from . import repository_root

WORKFLOW = ".github/workflows/release-assets.yaml"
JOB = "author-runtime-release"
FIXTURE = "build_system/release_site/scripts/write-release-site-ci-fixture.py"
#: What identifies a step as handling the candidate rather than provisioning.
HANDLED = "cache/target"
STEP_TIMEOUT_SECONDS = 600

ASSETS = Path("cache/target/assets")
CHANNEL_SOURCE = Path("cache/target/channel-source/manifest.json")
AUTHORED = Path("cache/target/source-channel")
#: Everything the steps write; the rehearsal starts and ends without any of it.
OUTPUTS = (
    ASSETS,
    AUTHORED,
    Path("cache/target/runtime-candidate"),
    Path("cache/target/asset-release"),
    Path("cache/target/runtime-release.json"),
)


def candidate_steps(root: Path) -> list[dict]:
    """The author job's steps that touch the candidate, in workflow order."""
    workflow = yaml.safe_load((root / WORKFLOW).read_text(encoding="utf-8"))
    steps = [step for step in workflow["jobs"][JOB]["steps"] if HANDLED in step.get("run", "")]
    if not steps:
        raise ValueError(f"{WORKFLOW}:{JOB} has no step that handles the candidate")
    return steps


def required_environment(root: Path, steps: list[dict]) -> set[str]:
    """What the runner would have filled in from a `${{ }}` expression."""
    workflow = yaml.safe_load((root / WORKFLOW).read_text(encoding="utf-8"))
    declared = {
        **(workflow.get("env") or {}),
        **workflow["jobs"][JOB]["env"],
        **{name: value for step in steps for name, value in step.get("env", {}).items()},
    }
    return {name for name, value in declared.items() if "${{" in str(value)}


def _remove(root: Path) -> None:
    for relative in OUTPUTS:
        path = root / relative
        if path.is_dir():
            shutil.rmtree(path)
        else:
            path.unlink(missing_ok=True)


def rehearse(root: Path) -> None:
    present = [str(path) for path in OUTPUTS if (root / path).exists()]
    if present:
        raise ValueError(f"refusing to overwrite what is already built: {', '.join(present)}")
    steps = candidate_steps(root)
    if missing := sorted(required_environment(root, steps) - set(os.environ)):
        raise ValueError(f"the author job is given values this rehearsal is not: {missing}")
    with tempfile.TemporaryDirectory() as temporary:
        fixture = Path(temporary) / "fixture"
        subprocess.run([sys.executable, str(root / FIXTURE), str(fixture)], cwd=root, check=True)
        try:
            shutil.copytree(fixture / "assets", root / ASSETS)
            # The real job starts from two directories of images and no manifest.
            (root / ASSETS / "manifest.json").unlink()
            (root / AUTHORED).mkdir(parents=True)
            shutil.copy2(root / CHANNEL_SOURCE, root / AUTHORED / "manifest.json")
            outputs = Path(temporary) / "outputs"
            for step in steps:
                print(f"rehearsing: {step['name']}", flush=True)
                subprocess.run(
                    ["bash", "-e", "-c", step["run"]],
                    cwd=root,
                    env={**os.environ, "GITHUB_OUTPUT": str(outputs)},
                    timeout=STEP_TIMEOUT_SECONDS,
                    check=True,
                )
        finally:
            _remove(root)


def main() -> int:
    try:
        rehearse(repository_root())
    except subprocess.CalledProcessError as error:
        print(f"authoring this runtime would fail (exit {error.returncode})", file=sys.stderr)
        return 1
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        print(f"authoring this runtime would fail: {error}", file=sys.stderr)
        return 1
    print("the author job accepts this release's revision, source and mirrors")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
