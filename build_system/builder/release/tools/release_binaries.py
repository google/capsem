"""Cut or rebuild one serialized Capsem binary release."""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
import tomllib
from collections.abc import Sequence
from contextlib import suppress
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

from . import repository_root
from .nightly_proof import require_passing_nightly
from .release_version_tag import (
    discard_claimed_version,
    ensure_version_tag,
    remote_version_target,
)

ROOT = repository_root()

CHANNELS = {"stable", "nightly"}
VERSION_COHORT_PATHS = (
    Path("Cargo.toml"),
    Path("Cargo.lock"),
    Path("crates/capsem-app/tauri.conf.json"),
    Path("build_system/pyproject.toml"),
    Path("build_system/uv.lock"),
)

SOURCE_COMMIT = re.compile(r"[0-9a-f]{40}\Z")
RUN_FIELDS = "databaseId,displayTitle,headSha,headBranch,status,conclusion"


@dataclass(frozen=True)
class CommandResult:
    stdout: str


@dataclass(frozen=True)
class ReleaseRun:
    database_id: str
    display_title: str
    head_sha: str
    head_branch: str
    status: str
    conclusion: str


class Runner:
    def run(
        self,
        argv: Sequence[str],
        *,
        capture: bool = False,
        env: dict[str, str] | None = None,
    ) -> CommandResult:
        completed = subprocess.run(
            list(argv),
            cwd=ROOT,
            check=True,
            text=True,
            stdout=subprocess.PIPE if capture else None,
            env=env,
        )
        return CommandResult(stdout=completed.stdout or "")


class RunCommand(Protocol):
    def run(
        self,
        argv: Sequence[str],
        *,
        capture: bool = False,
        env: dict[str, str] | None = None,
    ) -> CommandResult: ...


def _capture(runner: RunCommand, *argv: str) -> str:
    return runner.run(argv, capture=True).stdout.strip()


def _validate_start(runner: RunCommand, channel: str, source_commit: str) -> None:
    if channel not in CHANNELS:
        raise ValueError(f"channel must be stable or nightly, got {channel!r}")
    if SOURCE_COMMIT.fullmatch(source_commit) is None:
        raise ValueError("source commit must be 40-character lowercase hexadecimal")
    if _capture(runner, "git", "status", "--porcelain", "--untracked-files=all"):
        raise ValueError("release-binaries requires a clean working tree")
    if _capture(runner, "git", "branch", "--show-current"):
        raise ValueError("release-binaries must run from a detached source commit")
    head = _capture(runner, "git", "rev-parse", "HEAD")
    if head != source_commit:
        raise ValueError(f"release source is {head}, expected {source_commit}")


def _project_version() -> str:
    cargo = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version = "(\d+\.\d+\.\d+)"$', cargo, re.MULTILINE)
    if match is None:
        raise ValueError("Cargo.toml workspace version is missing or invalid")
    return match.group(1)


def _version_line(path: Path) -> str:
    content = path.read_text(encoding="utf-8")
    match = re.search(r'^version = "(\d+\.\d+\.\d+)"$', content, re.MULTILINE)
    if match is None:
        raise RuntimeError(f"release version cohort is missing a version in {path}")
    return match.group(1)


def _lock_package_versions(
    path: Path,
    *,
    package_name: str | None = None,
    package_prefix: str | None = None,
    workspace_only: bool = False,
) -> set[str]:
    versions: set[str] = set()
    for block in re.split(r"(?m)^\[\[package\]\]\s*$", path.read_text(encoding="utf-8")):
        name_match = re.search(r'^name = "([^"]+)"$', block, re.MULTILINE)
        version_match = re.search(
            r'^version = "(\d+\.\d+\.\d+)"$',
            block,
            re.MULTILINE,
        )
        if name_match is None or version_match is None:
            continue
        name = name_match.group(1)
        if package_name is not None and name != package_name:
            continue
        if package_prefix is not None and not name.startswith(package_prefix):
            continue
        if workspace_only and re.search(r"^source = ", block, re.MULTILINE):
            continue
        versions.add(version_match.group(1))
    return versions


# Independent of Cargo.toml so moving off the intended line is not tautological.
RELEASE_CONFIG = tomllib.loads((ROOT / "config" / "gate.toml").read_text(encoding="utf-8"))[
    "release"
]
RELEASE_LINE = RELEASE_CONFIG["line"]
SOURCE_REF_TEMPLATE = RELEASE_CONFIG["source_ref_template"]
TAGGER_NAME = RELEASE_CONFIG["tagger_name"]
TAGGER_EMAIL = RELEASE_CONFIG["tagger_email"]


def _validate_version_cohort(version: str) -> None:
    tauri = json.loads((ROOT / "crates/capsem-app/tauri.conf.json").read_text(encoding="utf-8"))
    cohort = {
        "release line": {".".join(version.split(".")[:2])},
        "Cargo.toml": {version},
        "Cargo.lock workspace packages": _lock_package_versions(
            ROOT / "Cargo.lock",
            package_prefix="capsem",
            workspace_only=True,
        ),
        "tauri.conf.json": {str(tauri.get("version", ""))},
        "build_system/pyproject.toml": {_version_line(ROOT / "build_system/pyproject.toml")},
        "build_system/uv.lock capsem-builder package": _lock_package_versions(
            ROOT / "build_system/uv.lock",
            package_name="capsem-builder",
        ),
    }
    expected = {
        label: ({RELEASE_LINE} if label == "release line" else {version}) for label in cohort
    }
    mismatches = {
        label: sorted(values) for label, values in cohort.items() if values != expected[label]
    }
    if mismatches:
        raise RuntimeError(f"release version cohort is inconsistent for {version}: {mismatches}")


def _matching_run(
    runner: RunCommand,
    ref: str,
    source_commit: str,
    tag: str,
    channel: str,
    dispatch_id: str | None = None,
) -> ReleaseRun | None:
    raw = _capture(
        runner,
        "gh",
        "run",
        "list",
        "--workflow",
        "release.yaml",
        "--branch",
        ref,
        "--commit",
        source_commit,
        "--event",
        "workflow_dispatch",
        "--limit",
        "20",
        "--json",
        "databaseId,displayTitle,headSha,headBranch,status,conclusion",
    )
    try:
        rows = json.loads(raw or "[]")
    except json.JSONDecodeError as error:
        raise RuntimeError(f"GitHub returned invalid release run JSON: {error}") from error
    if not isinstance(rows, list):
        raise RuntimeError("GitHub release run query did not return a list")
    title = f"Release {channel} {tag}"
    exact_title = f"{title} {dispatch_id}" if dispatch_id is not None else None
    matches = []
    for row in rows:
        if not isinstance(row, dict):
            continue
        display_title = row.get("displayTitle")
        if exact_title is not None:
            matched = display_title == exact_title
        else:
            matched = display_title == title or (
                isinstance(display_title, str) and display_title.startswith(f"{title} ")
            )
        if matched:
            matches.append(row)
    if not matches:
        return None
    if dispatch_id is not None and len(matches) != 1:
        raise RuntimeError(f"GitHub returned multiple release runs for dispatch {dispatch_id}")
    row = matches[0]
    database_id = row.get("databaseId")
    display_title = row.get("displayTitle")
    head_sha = row.get("headSha")
    head_branch = row.get("headBranch")
    status = row.get("status")
    conclusion = row.get("conclusion")
    if (
        not isinstance(database_id, int)
        or not isinstance(display_title, str)
        or head_sha != source_commit
        or head_branch != ref
        or not isinstance(status, str)
    ):
        raise RuntimeError(f"GitHub returned a malformed matching release run: {row}")
    if conclusion is None:
        conclusion = ""
    if not isinstance(conclusion, str):
        raise RuntimeError(f"GitHub returned a malformed matching release conclusion: {row}")
    return ReleaseRun(str(database_id), display_title, head_sha, head_branch, status, conclusion)


def _wait_for_run(
    runner: RunCommand,
    ref: str,
    source_commit: str,
    tag: str,
    channel: str,
    dispatch_id: str,
) -> ReleaseRun:
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        run = _matching_run(runner, ref, source_commit, tag, channel, dispatch_id)
        if run is not None:
            return run
        time.sleep(2)
    raise RuntimeError(f"timed out waiting for release.yaml run for {channel}/{tag}")


def _dispatch_release(
    runner: RunCommand,
    *,
    ref: str,
    source_commit: str,
    tag: str,
    channel: str,
    publish: bool,
    dispatch_id: str,
    client_run_id: str = "",
) -> None:
    runner.run(
        (
            "gh",
            "workflow",
            "run",
            "release.yaml",
            "--ref",
            ref,
            "-f",
            f"tag={tag}",
            "-f",
            f"channel={channel}",
            "-f",
            f"publish={str(publish).lower()}",
            "-f",
            f"dispatch_id={dispatch_id}",
            "-f",
            f"source_commit={source_commit}",
            *(("-f", f"client_run_id={client_run_id}") if client_run_id else ()),
        )
    )


def _complete_run(
    runner: RunCommand,
    run: ReleaseRun,
    tag: str,
    channel: str,
    source_commit: str,
    ref: str,
) -> str:
    while True:
        if run.status != "completed":
            # A transient API 5xx kills the watcher, not the authoritative run.
            with suppress(subprocess.CalledProcessError):
                runner.run(("gh", "run", "watch", run.database_id, "--exit-status"))
        viewed = json.loads(
            _capture(runner, "gh", "run", "view", run.database_id, "--json", RUN_FIELDS)
        )
        status = viewed.get("status")
        conclusion = viewed.get("conclusion")
        identity_changed = (
            str(viewed.get("databaseId")) != run.database_id
            or viewed.get("displayTitle") != run.display_title,
            viewed.get("headSha") != source_commit,
            viewed.get("headBranch") != ref,
        )
        if any(identity_changed) or not isinstance(status, str) or not isinstance(conclusion, str):
            raise RuntimeError(f"release run identity changed: {viewed}")
        if status == "completed":
            break
        run = ReleaseRun(run.database_id, run.display_title, source_commit, ref, status, conclusion)
    if conclusion != "success":
        raise RuntimeError(
            f"{channel}/{tag} release run {run.database_id} completed with "
            f"{conclusion or 'an unknown conclusion'}; diagnose that run "
            "before retrying changed code"
        )
    return run.database_id


def _resume_release(
    runner: RunCommand,
    *,
    ref: str,
    source_commit: str,
    tag: str,
    channel: str,
    publish: bool,
    force_rebuild: bool = False,
    client_run_id: str = "",
) -> str:
    run = _matching_run(runner, ref, source_commit, tag, channel)
    # Each night is a new rehearsal. An earlier night's verdict on the same
    # commit is not this one's; only a run still in progress is joined.
    if channel == "nightly" and run is not None and run.status == "completed":
        run = None
    if run is not None:
        if run.status != "completed" or run.conclusion != "success":
            return _complete_run(runner, run, tag, channel, source_commit, ref)
        if not force_rebuild:
            return _complete_run(runner, run, tag, channel, source_commit, ref)

    dispatch_id = f"capsem-binaries-{os.getpid()}-{time.time_ns()}"
    _dispatch_release(
        runner,
        ref=ref,
        source_commit=source_commit,
        tag=tag,
        channel=channel,
        publish=publish,
        dispatch_id=dispatch_id,
        **({"client_run_id": client_run_id} if client_run_id else {}),
    )
    run = _wait_for_run(runner, ref, source_commit, tag, channel, dispatch_id)
    return _complete_run(runner, run, tag, channel, source_commit, ref)


def _resume_clients(runner: RunCommand, tag: str, native_source: str, controller: str) -> str:
    """An existing public native identity permits only its exact client continuation."""
    from .client_recovery import CLIENT_SOURCE_PATHS, RUN_FIELDS
    from .verify_release_recovery_run import verify_client_recovery_run

    try:
        release = json.loads(_capture(runner, "gh", "release", "view", tag, "--repo", "google/capsem",
                                      "--json", "isDraft,isPrerelease,targetCommitish,tagName"))
    except (json.JSONDecodeError, subprocess.CalledProcessError) as error:
        raise RuntimeError(f"immutable version tag {tag} points at {native_source}, not {controller}; no public client continuation") from error
    if release != {"isDraft": False, "isPrerelease": False, "targetCommitish": native_source, "tagName": tag}:
        raise ValueError("immutable native identity is not the expected public stable release")
    changed = _capture(runner, "git", "diff", "--name-only", native_source, controller,
                       "--", *CLIENT_SOURCE_PATHS)
    if changed:
        raise ValueError("client continuation cannot change qualified clients or dependency locks")
    rows = json.loads(_capture(runner, "gh", "run", "list", "--repo", "google/capsem", "--workflow",
                              "release.yaml", "--commit", native_source, "--event", "workflow_dispatch",
                              "--limit", "20", "--json", "databaseId"))
    for row in rows:
        run_id = str(row["databaseId"])
        record = json.loads(_capture(runner, "gh", "run", "view", run_id, "--repo", "google/capsem", "--json", RUN_FIELDS))
        try:
            verify_client_recovery_run(record, run_id, native_source)
        except ValueError:
            continue
        print(f"Client-only continuation for {tag}: native source {native_source}; publisher source {controller}", flush=True)
        return _resume_release(runner, ref=SOURCE_REF_TEMPLATE.format(source_commit=controller),
                               source_commit=controller, tag=tag, channel="stable", publish=True,
                               client_run_id=run_id)
    raise ValueError("no completed native release run failed only at client publication")


def precheck_release_binaries(channel: str, source_commit: str, runner: RunCommand) -> None:
    """Validate immutable prepared source before the expensive proof."""
    _validate_start(runner, channel, source_commit)
    version = _project_version()
    _validate_version_cohort(version)
    # Only a new version waits for the nightly. One that is already claimed or
    # public must be able to finish, whatever happened to the nightly since.
    if channel == "stable" and remote_version_target(runner, f"v{version}") is None:
        require_passing_nightly(runner, source_commit)


def release_binaries(channel: str, source_commit: str, runner: RunCommand) -> tuple[str, str]:
    _validate_start(runner, channel, source_commit)
    version = _project_version()
    _validate_version_cohort(version)
    tag = f"v{version}"
    if channel == "nightly":
        # `v*` names the one stable release of a version. A nightly that
        # claimed it would take the version away from that release.
        return tag, _resume_release(
            runner, ref=SOURCE_REF_TEMPLATE.format(source_commit=source_commit),
            source_commit=source_commit, tag=tag, channel=channel, publish=False,
        )
    target = remote_version_target(runner, tag)
    if channel == "stable" and target is not None and target != source_commit:
        return tag, _resume_clients(runner, tag, target, source_commit)
    claimed = target is None
    publish = ensure_version_tag(
        runner,
        tag=tag,
        channel=channel,
        source_commit=source_commit,
        tagger_name=TAGGER_NAME,
        tagger_email=TAGGER_EMAIL,
    )
    ref = SOURCE_REF_TEMPLATE.format(source_commit=source_commit)
    try:
        run_id = _resume_release(
            runner,
            ref=ref,
            source_commit=source_commit,
            tag=tag,
            channel=channel,
            publish=publish,
            force_rebuild=not publish,
        )
    except BaseException:
        if claimed:
            discard_claimed_version(runner, tag)
        raise
    return tag, run_id


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--precheck",
        action="store_true",
        help="check release notes only when a new immutable identity is needed",
    )
    parser.add_argument("channel", choices=sorted(CHANNELS))
    parser.add_argument("source_commit")
    args = parser.parse_args()
    try:
        runner = Runner()
        if args.precheck:
            precheck_release_binaries(args.channel, args.source_commit, runner)
            return 0
        tag, run_id = release_binaries(args.channel, args.source_commit, runner)
    except (OSError, subprocess.CalledProcessError, RuntimeError, ValueError) as error:
        print(f"release-binaries failed: {error}", file=sys.stderr)
        return 1
    repository = os.environ.get("GITHUB_REPOSITORY")
    if repository:
        print(
            f"completed binary release/rebuild for {tag}: "
            f"https://github.com/{repository}/actions/runs/{run_id}"
        )
    else:
        print(f"completed binary release/rebuild for {tag}; GitHub Actions run {run_id}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
