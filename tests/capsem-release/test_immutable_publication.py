from __future__ import annotations

import os
import subprocess
from pathlib import Path

import pytest
from capsem_builder.release.tools import verify_immutable_publication as VERIFY

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "build_system" / "scripts" / "release" / "verify-immutable-publication.py"
PUBLISHER = ROOT / "build_system" / "scripts" / "release" / "publish-immutable-release-assets.sh"


def _publication(root: Path) -> None:
    root.mkdir()
    (root / "channel-source-nightly.json").write_bytes(b'{"channel":"nightly"}\n')
    (root / "x86_64-rootfs.erofs").write_bytes(b"rootfs")


def _fake_gh(bin_dir: Path) -> Path:
    executable = bin_dir / "gh"
    executable.write_text(
        """#!/usr/bin/env python3
import os
from pathlib import Path
import shutil
import sys

args = sys.argv[1:]
state = Path(os.environ["FAKE_GH_STATE"])
marker = state / "release"
title = state / "title"
assets = state / "assets"
assets.mkdir(parents=True, exist_ok=True)
if args[:2] == ["release", "view"]:
    if not marker.exists():
        raise SystemExit(1)
    if "--json" in args:
        field = args[args.index("--json") + 1]
        if field == "assets":
            print(len(list(assets.iterdir())))
        elif field == "name":
            print(title.read_text(encoding="utf-8"), end="")
        else:
            raise SystemExit(f"unsupported release view field: {field}")
elif args[:2] == ["release", "create"]:
    marker.touch()
    title.write_text(args[args.index("--title") + 1], encoding="utf-8")
    (state / "create-args").write_text("\\n".join(args), encoding="utf-8")
elif args[:2] == ["release", "edit"]:
    title.write_text(args[args.index("--title") + 1], encoding="utf-8")
elif args[:2] == ["release", "download"]:
    destination = Path(args[args.index("--dir") + 1])
    for source in assets.iterdir():
        shutil.copy2(source, destination / source.name)
elif args[:2] == ["release", "upload"]:
    source = Path(args[3])
    destination = assets / source.name
    if destination.exists():
        print(f"refusing clobber: {destination}", file=sys.stderr)
        raise SystemExit(1)
    shutil.copy2(source, destination)
    upload_log = state / "uploads.log"
    with upload_log.open("a", encoding="utf-8") as output:
        output.write(f"{source.name}\\n")
    upload_count = len(upload_log.read_text(encoding="utf-8").splitlines())
    if upload_count == int(os.environ.get("FAKE_GH_FAIL_AFTER_UPLOAD", "0")):
        print("simulated interrupted publication", file=sys.stderr)
        raise SystemExit(1)
else:
    print(f"unsupported fake gh invocation: {args}", file=sys.stderr)
    raise SystemExit(2)
""",
        encoding="utf-8",
    )
    executable.chmod(0o755)
    return executable


def _publisher_env(tmp_path: Path) -> dict[str, str]:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    _fake_gh(bin_dir)
    notes = tmp_path / "notes.md"
    notes.write_text("notes\n", encoding="utf-8")
    return {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "FAKE_GH_STATE": str(tmp_path / "remote"),
        "CAPSEM_RELEASE_CREATE_TITLE": "Capsem test",
        "CAPSEM_RELEASE_CREATE_NOTES_FILE": str(notes),
    }


def test_identical_immutable_publication_is_resumable(tmp_path: Path) -> None:
    expected = tmp_path / "expected"
    actual = tmp_path / "actual"
    _publication(expected)
    _publication(actual)

    VERIFY.verify_identical_publication(expected, actual)


def test_partial_owned_publication_reports_only_missing_files(tmp_path: Path) -> None:
    expected = tmp_path / "expected"
    actual = tmp_path / "actual"
    _publication(expected)
    actual.mkdir()
    (actual / "channel-source-nightly.json").write_bytes(b'{"channel":"nightly"}\n')
    (actual / "unrelated.pkg").write_bytes(b"package")

    assert VERIFY.verify_resumable_owned_publication(expected, actual) == ["x86_64-rootfs.erofs"]


def test_complete_owned_publication_ignores_other_stage_files(tmp_path: Path) -> None:
    expected = tmp_path / "expected"
    actual = tmp_path / "actual"
    _publication(expected)
    _publication(actual)
    (actual / "unrelated.pkg").write_bytes(b"package")

    assert VERIFY.verify_resumable_owned_publication(expected, actual) == []


def test_resumable_owned_publication_rejects_existing_byte_drift(
    tmp_path: Path,
) -> None:
    expected = tmp_path / "expected"
    actual = tmp_path / "actual"
    _publication(expected)
    _publication(actual)
    (actual / "x86_64-rootfs.erofs").write_bytes(b"changed")

    with pytest.raises(ValueError, match="byte mismatch"):
        VERIFY.verify_resumable_owned_publication(expected, actual)


def test_publisher_creates_then_reuses_complete_immutable_release(
    tmp_path: Path,
) -> None:
    expected = tmp_path / "expected"
    _publication(expected)
    env = _publisher_env(tmp_path)

    first = subprocess.run(
        [PUBLISHER, "v1.6.test", expected],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )
    second = subprocess.run(
        [PUBLISHER, "v1.6.test", expected],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    assert first.returncode == 0, first.stderr
    assert second.returncode == 0, second.stderr
    assert sorted(path.name for path in (tmp_path / "remote" / "assets").iterdir()) == [
        "channel-source-nightly.json",
        "x86_64-rootfs.erofs",
    ]


@pytest.mark.parametrize(("tag", "latest"), [
    ("v9.9.1", True),
    ("runtime-stable-9.9.1-30bf5796cb34", False),
    ("runtime-nightly-9.9.1-30bf5796cb34", False),
])
def test_only_a_product_version_may_become_the_latest_release(
    tmp_path: Path, tag: str, latest: bool,
) -> None:
    """GitHub shows the newest release as Latest unless told otherwise, so each
    nightly runtime took that label from the stable version people download."""
    expected = tmp_path / "expected"
    _publication(expected)
    result = subprocess.run(
        [PUBLISHER, tag, expected], env=_publisher_env(tmp_path),
        text=True, capture_output=True, check=False,
    )
    assert result.returncode == 0, result.stderr
    created = (tmp_path / "remote" / "create-args").read_text(encoding="utf-8").splitlines()
    assert ("--latest=false" in created) is not latest, created


def test_publisher_uploads_source_manifest_last_and_resumes_interruption(
    tmp_path: Path,
) -> None:
    expected = tmp_path / "expected"
    _publication(expected)
    env = {
        **_publisher_env(tmp_path),
        "FAKE_GH_FAIL_AFTER_UPLOAD": "1",
    }

    interrupted = subprocess.run(
        [PUBLISHER, "v1.6.test", expected],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    remote = tmp_path / "remote"
    assert interrupted.returncode != 0
    assert sorted(path.name for path in (remote / "assets").iterdir()) == ["x86_64-rootfs.erofs"]

    env.pop("FAKE_GH_FAIL_AFTER_UPLOAD")
    resumed = subprocess.run(
        [PUBLISHER, "v1.6.test", expected],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    assert resumed.returncode == 0, resumed.stderr
    assert (remote / "uploads.log").read_text(encoding="utf-8").splitlines() == [
        "x86_64-rootfs.erofs",
        "channel-source-nightly.json",
    ]


def test_publisher_reconciles_an_incomplete_release_title_to_exact_source(
    tmp_path: Path,
) -> None:
    expected = tmp_path / "expected"
    _publication(expected)
    env = _publisher_env(tmp_path)
    remote = tmp_path / "remote"
    remote.mkdir()
    (remote / "release").touch()
    (remote / "title").write_text("Capsem test (old-source)", encoding="utf-8")
    assets = remote / "assets"
    assets.mkdir()
    (assets / "x86_64-rootfs.erofs").write_bytes(b"rootfs")

    result = subprocess.run(
        [PUBLISHER, "v1.6.test", expected],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode == 0, result.stderr
    assert (remote / "title").read_text(encoding="utf-8") == "Capsem test"
    assert (assets / "channel-source-nightly.json").is_file()


def test_publisher_refuses_to_retitle_a_completed_immutable_release(
    tmp_path: Path,
) -> None:
    expected = tmp_path / "expected"
    _publication(expected)
    env = _publisher_env(tmp_path)
    remote = tmp_path / "remote"
    remote.mkdir()
    (remote / "release").touch()
    old_title = "Capsem test (old-source)"
    (remote / "title").write_text(old_title, encoding="utf-8")
    assets = remote / "assets"
    _publication(assets)

    result = subprocess.run(
        [PUBLISHER, "v1.6.test", expected],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode != 0
    assert "completed immutable release title" in result.stderr
    assert (remote / "title").read_text(encoding="utf-8") == old_title


def test_publisher_rejects_drift_without_clobbering_remote_bytes(
    tmp_path: Path,
) -> None:
    expected = tmp_path / "expected"
    _publication(expected)
    env = _publisher_env(tmp_path)
    subprocess.run(
        [PUBLISHER, "v1.6.test", expected],
        env=env,
        check=True,
        capture_output=True,
        text=True,
    )
    remote = tmp_path / "remote" / "assets" / "x86_64-rootfs.erofs"
    remote.write_bytes(b"remote-drift")

    result = subprocess.run(
        [PUBLISHER, "v1.6.test", expected],
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )

    assert result.returncode != 0
    assert "byte mismatch" in result.stderr
    assert remote.read_bytes() == b"remote-drift"


@pytest.mark.parametrize("mutation", ("missing", "extra", "changed", "nested"))
def test_immutable_publication_rejects_any_file_set_or_byte_drift(
    tmp_path: Path,
    mutation: str,
) -> None:
    expected = tmp_path / "expected"
    actual = tmp_path / "actual"
    _publication(expected)
    _publication(actual)
    if mutation == "missing":
        (actual / "x86_64-rootfs.erofs").unlink()
    elif mutation == "extra":
        (actual / "unexpected").write_bytes(b"extra")
    elif mutation == "changed":
        (actual / "x86_64-rootfs.erofs").write_bytes(b"changed")
    else:
        (actual / "nested").mkdir()

    with pytest.raises(ValueError, match="publication"):
        VERIFY.verify_identical_publication(expected, actual)


def test_immutable_publication_rejects_symlinked_files(tmp_path: Path) -> None:
    expected = tmp_path / "expected"
    actual = tmp_path / "actual"
    _publication(expected)
    _publication(actual)
    target = actual / "x86_64-rootfs.erofs"
    target.unlink()
    target.symlink_to(expected / "x86_64-rootfs.erofs")

    with pytest.raises(ValueError, match="unsafe entry"):
        VERIFY.verify_identical_publication(expected, actual)
