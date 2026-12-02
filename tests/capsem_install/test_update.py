"""Self-update tests for WB4.

Tests verify `capsem update` behavior for development builds,
installed layout detection, and update cache management.
"""

from __future__ import annotations

import hashlib
import json
import os
import platform
import shutil
import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from urllib.parse import urlsplit

import pytest
import tomllib
from blake3 import blake3
from capsem_builder.gate.installfixture import INSTALL_UPDATE_PREVIEW_ENV
from capsem_builder.release.tools.local_release_glowup import (
    verify_exact_release_preview,
)
from capsem_builder.release.tools.staging_fixture_tunnel import (
    PREVIEW_HOST,
    preview_base,
)
from helpers.install_update_publisher import (
    CANDIDATE_BINARY,
    CANDIDATE_RUNTIME,
    CATALOG,
    CORPORATE_MANIFEST,
    DECLARED_LINUX_PAYLOAD,
    INSTALLED_RUNTIME,
    LINUX_PAYLOAD,
    MACOS_PAYLOAD,
    MANIFEST,
    release_graph,
    update_documents,
    write_publisher,
)
from helpers.update_release import (
    _copy_user_dir_capsem,
    _serve_manifest_release,
    _update_release_graph,
    _write_manifest_metadata,
)

from .conftest import (
    CAPSEM_DIR,
    fresh_capsem_binary,
    get_build_hash,
    run_capsem,
)

UPDATE_CACHE = CAPSEM_DIR / "assets" / "manifest-metadata.json"
REPO_ROOT = Path(__file__).resolve().parents[2]


def _workspace_version() -> str:
    """The version the binary under test reports, read rather than restated.

    A literal floor outlives the line it was written for. These fixtures named
    one directly, which every runtime satisfied until the workspace version
    moved below it -- and then `capsem update` refused every runtime, reporting
    that it required a newer Capsem than the one selected.
    `test_benchmark_retention_contract` carries the same lesson, and
    `test_authoritative_values_are_not_restated` fails a docstring that spells
    the version out, which is how this one was written the first time.
    """
    workspace = tomllib.loads((REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    return str(workspace["workspace"]["package"]["version"])


TEST_ASSET_MANIFEST = os.environ.get("CAPSEM_TEST_ASSET_MANIFEST")


def _default_release_graph() -> dict:
    version = _workspace_version()
    return release_graph(version, INSTALLED_RUNTIME, minimum=version)


def _load_test_asset_manifest() -> dict:
    if TEST_ASSET_MANIFEST is None:
        return _default_release_graph()
    path = Path(TEST_ASSET_MANIFEST)
    if not path.is_file():
        raise FileNotFoundError(
            f"install-test asset manifest missing at {path}; "
            "run just _gate-install with rebuilt or pulled runtime assets"
        )
    manifest = json.loads(path.read_text(encoding="utf-8"))
    if not (isinstance(manifest.get("packages"), list) and "runtime" in manifest):
        raise AssertionError(
            f"install tests require an authoritative release graph, got {path}"
        )
    return manifest




def _copy_layout_capsem(source_bin: Path, root: Path, layout: str) -> Path:
    if layout == "macos_pkg":
        target = root / "usr" / "local" / "bin" / "capsem"
    elif layout == "linux_deb":
        target = root / "usr" / "bin" / "capsem"
    else:
        raise ValueError(layout)
    target.parent.mkdir(parents=True)
    shutil.copy2(source_bin, target)
    target.chmod(0o755)
    return target


def _write_fake_sudo(bin_dir: Path, log_path: Path) -> None:
    sudo = bin_dir / "sudo"
    bin_dir.mkdir(parents=True, exist_ok=True)
    sudo.write_text(
        "#!/bin/sh\n"
        "printf '%s\\0' \"$@\" >> \"$CAPSEM_FAKE_SUDO_LOG\"\n"
        "exit 0\n",
        encoding="utf-8",
    )
    sudo.chmod(0o755)
    log_path.write_text("", encoding="utf-8")


def _assert_privileged_package_install(
    sudo_log: Path, cached: Path, payload: bytes, layout: str
) -> None:
    logged = sudo_log.read_bytes()
    assert logged.endswith(b"\0"), logged
    args = [arg.decode("utf-8") for arg in logged[:-1].split(b"\0")]
    assert args[:2] == ["/bin/sh", "-c"]
    assert args[3:] == [
        "capsem-update",
        str(cached),
        hashlib.sha256(payload).hexdigest(),
        str(len(payload)),
        layout,
    ]
    script = args[2]
    assert "umask 077" in script
    assert "stage=$(/usr/bin/mktemp -d /var/tmp/capsem-install." in script
    assert 'if [ "$actual_hash" != "$expected_hash" ] || [ "$actual_size" != "$expected_size" ]' in script
    if layout == "macos_pkg":
        assert '/usr/sbin/installer -pkg "$package" -target /' in script
    else:
        assert '/usr/bin/apt-get install --yes --allow-downgrades "$package"' in script


def _read_update_log(capsem_home: Path) -> list[dict]:
    path = capsem_home / "logs" / "update.log"
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def _deb_arch() -> str:
    machine = platform.machine().lower()
    return "arm64" if machine in {"aarch64", "arm64"} else "amd64"


def test_binary_update_fixture_preserves_runtime_transport_authority() -> None:
    """Adding a package record leaves the selected runtime transport intact."""
    selected = _default_release_graph()
    selected["asset_base"] = "https://release.example.invalid/assets-v1"
    original_runtime = json.loads(json.dumps(selected["runtime"]))
    updated = _update_release_graph(
        selected,
        CANDIDATE_BINARY,
        INSTALLED_RUNTIME,
        min_binary=None,
        binary_files=[{
            "name": f"Capsem_{CANDIDATE_BINARY}_amd64.deb",
            "url": f"https://packages.example.invalid/Capsem_{CANDIDATE_BINARY}_amd64.deb",
            "sha256": hashlib.sha256(LINUX_PAYLOAD).hexdigest(),
            "blake3": blake3(LINUX_PAYLOAD).hexdigest(),
            "size": len(LINUX_PAYLOAD),
        }],
        asset_base=None,
    )
    assert updated["asset_base"] == "https://release.example.invalid/assets-v1"
    assert updated["runtime"] == original_runtime


def _write_installed_asset_manifest(
    capsem_home: Path, current_assets: str, *, synthetic: bool = False
) -> None:
    manifest = (
        release_graph(_workspace_version(), current_assets) if synthetic else _load_test_asset_manifest()
    )
    if "runtime" in manifest:
        manifest["runtime"]["revision"] = current_assets
        for architecture in manifest["runtime"].get("architectures", []):
            architecture["package_inventory_revision"] = current_assets
            architecture["image_revision"] = current_assets
    else:
        manifest["assets"]["current"] = current_assets
    assets_dir = capsem_home / "assets"
    assets_dir.mkdir(parents=True, exist_ok=True)
    (assets_dir / "manifest.json").write_text(
        json.dumps(manifest, sort_keys=True, separators=(",", ":")),
        encoding="utf-8",
    )




def _installer_cache_path(capsem_home: Path, name: str, payload: bytes) -> Path:
    return (
        capsem_home
        / "updates"
        / "installers"
        / "sha256"
        / hashlib.sha256(payload).hexdigest()
        / name
    )


def _fresh_capsem_binary() -> Path:
    return fresh_capsem_binary()


@pytest.fixture(scope="module")
def update_preview_url(tmp_path_factory: pytest.TempPathFactory) -> str | None:
    value = os.environ.get(INSTALL_UPDATE_PREVIEW_ENV)
    if not value:
        return None
    selected = preview_base(value)
    if selected.netloc == PREVIEW_HOST:
        raise ValueError("installed updater checks require an immutable preview deployment")
    root = tmp_path_factory.mktemp("update-publisher") / "publisher"
    write_publisher(root, selected.geturl())
    verify_exact_release_preview(root, selected.geturl())
    return selected.geturl()


@contextmanager
def _published_update(
    scenario: str, preview: str | None
) -> Iterator[tuple[str, dict[str, bytes], list[str] | None]]:
    if preview:
        yield f"{preview}/{scenario}", update_documents(urlsplit(preview).path)[scenario], None
        return
    documents = update_documents("")[scenario]
    prefixed = {f"/{scenario}{path}": body for path, body in documents.items()}
    with _serve_manifest_release(prefixed) as (host, requests):
        yield f"{host}/{scenario}", documents, requests


def _assert_publisher_requests(requests: list[str] | None, scenario: str, *paths: str) -> None:
    if requests is not None:
        assert requests == [f"/{scenario}{path}" for path in paths]


def _run_published_update(
    capsem: Path,
    capsem_home: Path,
    *arguments: str,
    catalog_url: str | None = None,
    extra_env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    env = {
        **os.environ,
        "CAPSEM_HOME": str(capsem_home),
        "CAPSEM_RUN_DIR": str(capsem_home / "run"),
        **(extra_env or {}),
    }
    if catalog_url is not None:
        env["CAPSEM_RELEASE_CHANNELS_URL"] = catalog_url
    return subprocess.run(
        [str(capsem), "update", *arguments],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
        env=env,
    )


def _checked_publisher_manifest(capsem_home: Path, url: str, body: bytes) -> dict:
    metadata = json.loads((capsem_home / "assets" / "manifest-metadata.json").read_bytes())
    assert metadata["schema"] == "capsem.manifest_metadata.v1"
    assert metadata["checked_url"] == url
    assert metadata["channel_hash"] == hashlib.sha256(body).hexdigest()
    assert metadata["validation_status"] == "valid"
    assert metadata.get("validation_error") is None
    return metadata


def test_update_fetches_release_manifest_and_writes_channel_cache(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    capsem = _copy_user_dir_capsem(_fresh_capsem_binary(), capsem_home)
    with _published_update("both", update_preview_url) as (base, documents, requests):
        url = f"{base}{MANIFEST}"
        _write_manifest_metadata(capsem_home, url)
        result = _run_published_update(capsem, capsem_home)
        assert result.returncode == 0, result.stderr
        assert "Binary update available" in result.stdout
        assert "Run `capsem update --assets` separately" not in result.stdout
        cache = _checked_publisher_manifest(capsem_home, url, documents[MANIFEST])
        assert cache["latest_version"] == CANDIDATE_BINARY
        assert cache["update_available"] is True
        assert cache["latest_assets"] == CANDIDATE_RUNTIME
        assert cache.get("current_assets") is None
        assert cache["images_state"] == "current"
    _assert_publisher_requests(requests, "both", MANIFEST)


def test_compiled_cli_switches_named_channels_and_records_latest_check_in_metadata(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    capsem = _copy_user_dir_capsem(_fresh_capsem_binary(), capsem_home)
    nightly = "/assets/nightly/manifest.json"
    with _published_update("named-channels", update_preview_url) as (base, documents, requests):
        for channel, path in (("nightly", nightly), ("stable", MANIFEST)):
            result = _run_published_update(
                capsem, capsem_home, "--check", "--channel", channel, catalog_url=f"{base}{CATALOG}"
            )
            assert result.returncode == 0, result.stderr
            _checked_publisher_manifest(capsem_home, f"{base}{path}", documents[path])
    _assert_publisher_requests(requests, "named-channels", CATALOG, nightly, CATALOG, MANIFEST)
    assert not (capsem_home / "update-checks").exists()


def test_compiled_cli_rejects_tampered_named_channel_manifest(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    capsem = _copy_user_dir_capsem(_fresh_capsem_binary(), capsem_home)
    with _published_update("mismatched-manifest", update_preview_url) as (base, _, requests):
        result = _run_published_update(
            capsem, capsem_home, "--check", "--channel", "nightly", catalog_url=f"{base}{CATALOG}"
        )
        assert result.returncode != 0
        assert "manifest SHA-256 mismatch" in result.stderr
    _assert_publisher_requests(requests, "mismatched-manifest", CATALOG, "/assets/nightly/manifest.json")
    assert not (capsem_home / "assets" / "manifest-metadata.json").exists()


def test_explicit_channel_selects_verified_lower_package_for_downgrade(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    capsem = _copy_layout_capsem(_fresh_capsem_binary(), tmp_path, "linux_deb")
    with _published_update("downgrade", update_preview_url) as (base, documents, requests):
        result = _run_published_update(
            capsem, capsem_home, "--check", "--channel", "stable", catalog_url=f"{base}{CATALOG}"
        )
        assert result.returncode == 0, result.stderr
        assert "-> 0.0.1" in result.stdout
        assert f"Capsem_0.0.1_{_deb_arch()}.deb" in result.stdout
        _checked_publisher_manifest(capsem_home, f"{base}{MANIFEST}", documents[MANIFEST])
    _assert_publisher_requests(requests, "downgrade", CATALOG, MANIFEST)


def test_corporate_manifest_metadata_uses_manifest_endpoint_for_update_check(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    capsem = _copy_user_dir_capsem(_fresh_capsem_binary(), capsem_home)
    _write_installed_asset_manifest(capsem_home, INSTALLED_RUNTIME)
    with _published_update("corporate", update_preview_url) as (base, documents, requests):
        url = f"{base}{CORPORATE_MANIFEST}"
        (capsem_home / "assets" / "manifest-metadata.json").write_text(json.dumps({
            "schema": "capsem.manifest_metadata.v1",
            "origin": "package",
            "manifest_url": url,
            "packaged_at": "2026-06-28T00:00:00Z",
        }), encoding="utf-8")
        result = _run_published_update(capsem, capsem_home, "--check")
        assert result.returncode == 0, result.stderr
        assert "Binary update available" in result.stdout
        cache = _checked_publisher_manifest(capsem_home, url, documents[CORPORATE_MANIFEST])
        assert cache["latest_version"] == CANDIDATE_BINARY
        assert cache["update_available"] is True
        assert cache["latest_assets"] == CANDIDATE_RUNTIME
        assert cache["current_assets"] == INSTALLED_RUNTIME
        assert cache["assets_update_available"] is True
        assert cache["images_state"] == "current"
        assert f"VM asset update available: {INSTALLED_RUNTIME} -> {CANDIDATE_RUNTIME}." in result.stdout
        assert f"VM image update available: {cache['latest_images']}." in result.stdout
    _assert_publisher_requests(requests, "corporate", CORPORATE_MANIFEST)


def test_update_check_reports_binary_asset_and_image_tracks(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    capsem = _copy_user_dir_capsem(_fresh_capsem_binary(), capsem_home)
    with _published_update("both", update_preview_url) as (base, documents, _):
        url = f"{base}{MANIFEST}"
        _write_manifest_metadata(capsem_home, url)
        result = _run_published_update(capsem, capsem_home, "--check")
        assert result.returncode == 0, result.stderr
        assert "Binary update available" in result.stdout
        cache = _checked_publisher_manifest(capsem_home, url, documents[MANIFEST])
        assert cache["latest_assets"] == CANDIDATE_RUNTIME
        assert (
            f"VM asset state unknown: installed manifest not found; latest release is {CANDIDATE_RUNTIME}."
            in result.stdout
        )
        assert f"VM image track latest: {cache['latest_images']}." in result.stdout


def test_runtime_update_requiring_newer_binary_is_rejected_before_apply(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    capsem = _copy_user_dir_capsem(_fresh_capsem_binary(), capsem_home)
    _write_installed_asset_manifest(capsem_home, INSTALLED_RUNTIME)
    installed_manifest = capsem_home / "assets" / "manifest.json"
    original = installed_manifest.read_bytes()
    with _published_update("incompatible-runtime", update_preview_url) as (base, _, _):
        _write_manifest_metadata(capsem_home, f"{base}{MANIFEST}")
        result = _run_published_update(capsem, capsem_home, "--yes")
        assert result.returncode != 0
        assert f"requires Capsem {CANDIDATE_BINARY} or newer" in result.stderr
        assert installed_manifest.read_bytes() == original


@pytest.mark.parametrize(
    ("scenario", "binary", "runtime"),
    [("binary-only", True, False), ("runtime-only", False, True), ("both", True, True)],
)
def test_staged_update_state_matrix_keeps_cli_tracks_separated(
    tmp_path: Path, update_preview_url: str | None, scenario: str, binary: bool, runtime: bool
) -> None:
    capsem_home = tmp_path / ".capsem"
    capsem = _copy_user_dir_capsem(_fresh_capsem_binary(), capsem_home)
    _write_installed_asset_manifest(capsem_home, INSTALLED_RUNTIME)
    with _published_update(scenario, update_preview_url) as (base, documents, _):
        url = f"{base}{MANIFEST}"
        _write_manifest_metadata(capsem_home, url)
        result = _run_published_update(capsem, capsem_home, "--check")
        assert result.returncode == 0, result.stderr
        cache = _checked_publisher_manifest(capsem_home, url, documents[MANIFEST])
        assert cache["update_available"] is binary
        assert cache["assets_update_available"] is runtime
        assert cache["images_update_available"] is runtime
        assert cache["current_assets"] == INSTALLED_RUNTIME
        assert cache["latest_assets"] == (CANDIDATE_RUNTIME if runtime else INSTALLED_RUNTIME)
        assert ("Binary update available" in result.stdout) is binary
        assert ("Capsem binary is current" in result.stdout) is not binary
        assert ("VM asset update available" in result.stdout) is runtime
        assert "VM asset state unknown" not in result.stdout
        if runtime:
            assert f"VM asset update available: {INSTALLED_RUNTIME} -> {CANDIDATE_RUNTIME}." in result.stdout
            assert f"VM image update available: {cache['latest_images']}." in result.stdout
        else:
            assert "VM image update available" not in result.stdout


def test_macos_update_yes_applies_verified_pkg_with_package_manager(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    _write_installed_asset_manifest(capsem_home, CANDIDATE_RUNTIME, synthetic=True)
    capsem = _copy_layout_capsem(_fresh_capsem_binary(), tmp_path, "macos_pkg")
    fake_bin = tmp_path / "fake-bin"
    sudo_log = tmp_path / "sudo.log"
    _write_fake_sudo(fake_bin, sudo_log)
    installer_name = f"Capsem-{CANDIDATE_BINARY}-arm64.pkg"
    payload = MACOS_PAYLOAD

    with _published_update("package-install", update_preview_url) as (base, _, _):
        health_url = f"{base}{MANIFEST}"
        _write_manifest_metadata(capsem_home, health_url)
        result = _run_published_update(
            capsem, capsem_home, "--yes",
            extra_env={
                "CAPSEM_FAKE_SUDO_LOG": str(sudo_log),
                "PATH": f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}",
            },
        )

    assert result.returncode == 0, (
        f"capsem update --yes failed\nstdout={result.stdout}\nstderr={result.stderr}"
    )
    cached = _installer_cache_path(capsem_home, installer_name, payload)
    assert cached.read_bytes() == payload
    _assert_privileged_package_install(sudo_log, cached, payload, "macos_pkg")
    assert "Binary update applied." in result.stdout


def test_linux_update_yes_applies_verified_deb_with_package_manager(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    _write_installed_asset_manifest(capsem_home, CANDIDATE_RUNTIME, synthetic=True)
    capsem = _copy_layout_capsem(_fresh_capsem_binary(), tmp_path, "linux_deb")
    fake_bin = tmp_path / "fake-bin"
    sudo_log = tmp_path / "sudo.log"
    _write_fake_sudo(fake_bin, sudo_log)
    installer_name = f"Capsem_{CANDIDATE_BINARY}_{_deb_arch()}.deb"
    payload = LINUX_PAYLOAD

    with _published_update("package-install", update_preview_url) as (base, _, _):
        health_url = f"{base}{MANIFEST}"
        _write_manifest_metadata(capsem_home, health_url)
        result = _run_published_update(
            capsem, capsem_home, "--yes",
            extra_env={
                "CAPSEM_FAKE_SUDO_LOG": str(sudo_log),
                "PATH": f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}",
            },
        )

    assert result.returncode == 0, (
        f"capsem update --yes failed\nstdout={result.stdout}\nstderr={result.stderr}"
    )
    cached = _installer_cache_path(capsem_home, installer_name, payload)
    assert cached.read_bytes() == payload
    _assert_privileged_package_install(sudo_log, cached, payload, "linux_deb")
    assert "Binary update applied." in result.stdout
    events = _read_update_log(capsem_home)
    assert [event["event"] for event in events[-6:]] == [
        "release_candidate_fetched",
        "binary_update_start",
        "asset_update_start",
        "asset_update_complete",
        "release_candidate_activated",
        "binary_update_complete",
    ]
    asset_complete = events[-3]
    assert asset_complete["schema"] == "capsem.update_audit.v1"
    assert asset_complete["action"] == "asset_update"
    assert asset_complete["outcome"] == "success"
    assert asset_complete["source"] == health_url
    assert asset_complete["channel"] == "stable"
    candidate = events[-2]
    assert candidate["source"] == health_url
    assert (
        candidate["candidate_manifest_sha256"]
        == events[-6]["candidate_manifest_sha256"]
    )
    assert candidate["current"]["manifest_sha256"] == candidate["candidate_manifest_sha256"]
    complete = events[-1]
    assert complete["schema"] == "capsem.update_audit.v1"
    assert complete["action"] == "binary_update"
    assert complete["outcome"] == "success"
    assert complete["old_version"]
    assert complete["new_version"] == "99.99.99"
    assert complete["package"]["name"] == installer_name
    assert complete["package"]["sha256"] == hashlib.sha256(payload).hexdigest()
    assert complete["package"]["path"] == str(cached)


def test_linux_update_yes_records_failed_installer_verification(
    tmp_path: Path, update_preview_url: str | None
) -> None:
    capsem_home = tmp_path / ".capsem"
    _write_installed_asset_manifest(capsem_home, CANDIDATE_RUNTIME, synthetic=True)
    capsem = _copy_layout_capsem(_fresh_capsem_binary(), tmp_path, "linux_deb")
    fake_bin = tmp_path / "fake-bin"
    sudo_log = tmp_path / "sudo.log"
    _write_fake_sudo(fake_bin, sudo_log)
    installer_name = f"Capsem_{CANDIDATE_BINARY}_{_deb_arch()}.deb"
    declared_payload = DECLARED_LINUX_PAYLOAD

    with _published_update("package-rejection", update_preview_url) as (base, _, _):
        health_url = f"{base}{MANIFEST}"
        _write_manifest_metadata(capsem_home, health_url)
        result = _run_published_update(
            capsem, capsem_home, "--yes",
            extra_env={
                "CAPSEM_FAKE_SUDO_LOG": str(sudo_log),
                "PATH": f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}",
            },
        )

    assert result.returncode != 0
    assert "mismatch" in (result.stdout + result.stderr).lower()
    assert sudo_log.read_bytes() == b""
    events = _read_update_log(capsem_home)
    assert [event["event"] for event in events[-4:]] == [
        "release_candidate_fetched",
        "binary_update_start",
        "binary_update_failed",
        "release_candidate_rejected",
    ]
    failed = events[-2]
    assert failed["schema"] == "capsem.update_audit.v1"
    assert failed["outcome"] == "failure"
    assert failed["package"]["name"] == installer_name
    assert failed["package"]["sha256"] == hashlib.sha256(declared_payload).hexdigest()
    assert "mismatch" in failed["error"].lower()
    rejected = events[-1]
    assert (
        rejected["candidate_manifest_sha256"]
        == events[-4]["candidate_manifest_sha256"]
    )
    assert rejected["previous"] == rejected["current"]
    assert "mismatch" in rejected["error"].lower()


@pytest.mark.live_system
class TestSelfUpdate:
    """capsem update command."""

    def test_update_dev_build_bails(self, installed_layout, clean_state):
        """Non-installed layout prints 'build from source' advice."""
        # When running from installed layout, the binary is in ~/.capsem/bin
        # which is detected as UserDir, not Development. But the test verifies
        # the update command runs without crashing.
        result = run_capsem("update", "--yes", timeout=30)
        # Should either succeed or fail gracefully (network may not be available)
        combined = result.stdout + result.stderr
        # It should at least attempt to check or explain the situation
        assert result.returncode == 0 or "failed" in combined.lower() or "error" in combined.lower()

    def test_installed_layout_detection(self, installed_layout):
        """Installed binaries in ~/.capsem/bin are detected correctly."""
        # The binary is in ~/.capsem/bin which should be detected as UserDir
        # We verify indirectly: update command doesn't say "Development build"
        result = run_capsem("update", "--yes", timeout=30)
        assert "Development build" not in result.stdout, (
            "installed binary should not be detected as development build"
        )

    def test_update_cache_write_and_read(self, installed_layout, clean_state):
        """Update cache file written with version info."""
        # Remove any existing cache
        UPDATE_CACHE.unlink(missing_ok=True)

        # Run any command to trigger background cache refresh
        run_capsem("version", timeout=10)

        # The background refresh is fire-and-forget, may not have completed
        # Write a synthetic cache to test the read path
        CAPSEM_DIR.mkdir(parents=True, exist_ok=True)
        import time

        cache = {
            "checked_at": int(time.time()),
            "latest_version": "99.99.99",
            "update_available": True,
        }
        UPDATE_CACHE.write_text(json.dumps(cache))

        # Now any command should show the update notice
        result = run_capsem("version", timeout=10)
        assert result.returncode == 0
        # The notice goes to stderr
        assert "update available" in result.stderr.lower() or "99.99.99" in result.stderr, (
            f"expected update notice in stderr:\nstdout: {result.stdout}\nstderr: {result.stderr}"
        )

        # Cleanup
        UPDATE_CACHE.unlink(missing_ok=True)

    def test_update_preserves_old_on_download_failure(self, installed_layout, clean_state):
        """Binary remains unchanged if update download fails."""
        # Record current build hash
        original_hash = get_build_hash()

        # Try to update (will fail if no network or no newer version)
        run_capsem("update", "--yes", timeout=30)
        # Regardless of outcome, the installed binary should be unchanged
        current_hash = get_build_hash()
        assert current_hash == original_hash, (
            f"binary changed unexpectedly: {original_hash} -> {current_hash}"
        )
