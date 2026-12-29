"""Artifact-level tests for build_system/packaging/macos/build-pkg.sh."""

import json
import plistlib
import shutil
import subprocess
import xml.etree.ElementTree as ET
from pathlib import Path

import pytest
from capsem_builder.cache.config import load_paths

REPO_ROOT = Path(__file__).resolve().parents[3]
SCRIPT = REPO_ROOT / "build_system" / "packaging" / "macos" / "build-pkg.sh"
DISTRIBUTION = SCRIPT.with_name("pkg-distribution.xml")
DECLARED_MACOS = ET.parse(DISTRIBUTION).findall(".//os-version")[0].attrib["min"]

REQUIRED_BINARIES = [
    "capsem",
    "capsem-service",
    "capsem-process",
    "capsem-ledger",
    "capsem-proxy",
    "capsem-router",
    "capsem-tui",

    "capsem-mcp-aggregator",
    "capsem-mcp-builtin",
    "capsem-gateway",
    "capsem-tray",
    "capsem-admin",
    "capsem-mock-server",
    "capsem-bench-rs",
]

pytestmark = pytest.mark.skipif(
    shutil.which("pkgutil") is None
    or shutil.which("pkgbuild") is None
    or shutil.which("productbuild") is None,
    reason="macOS package tools not available",
)


def _seed_app(app: Path, version: str = "0.0.0") -> None:
    contents = app / "Contents"
    macos = contents / "MacOS"
    macos.mkdir(parents=True)
    (macos / "capsem-app").write_text("#!/bin/sh\nexit 0\n")
    (macos / "capsem-app").chmod(0o755)
    (contents / "Info.plist").write_bytes(
        plistlib.dumps(
            {
                "CFBundleExecutable": "capsem-app",
                "CFBundleIdentifier": "org.capsem.test",
                "CFBundleName": "Capsem",
                "CFBundlePackageType": "APPL",
                "CFBundleShortVersionString": version,
                "CFBundleVersion": "0",
            }
        )
    )


def _seed_binaries(bin_dir: Path) -> None:
    bin_dir.mkdir(parents=True)
    for name in REQUIRED_BINARIES:
        path = bin_dir / name
        path.write_text(f"#!/bin/sh\necho {name}\n")
        if name == "capsem-ledger":
            # An opaque signed executable, never run. The system's own `true` is
            # built for the runner's macOS, which this package does not require.
            path.unlink()
            subprocess.run(
                ["cc", f"-mmacosx-version-min={DECLARED_MACOS}", "-x", "c", "-", "-o", str(path)],
                input="int main(void) { return 0; }\n",
                text=True,
                check=True,
            )
            subprocess.run(["codesign", "--force", "--sign", "-", str(path)], check=True)
        path.chmod(0o755)


def _seed_manifest_and_local_assets(manifest: Path, assets_dir: Path) -> None:
    digest = "b" * 64
    manifest.write_text(
        json.dumps(
            {
                "format": 2,
                "version": "9.9.9-test",
                "assets": {
                    "current": "test-release",
                    "releases": {
                        "test-release": {
                            "arches": {
                                "arm64": {"rootfs.erofs": {"hash": digest}},
                                "x86_64": {"rootfs.erofs": {"hash": digest}},
                            }
                        }
                    },
                },
                "binaries": {},
            },
            sort_keys=True,
        )
        + "\n"
    )
    for arch in ("arm64", "x86_64"):
        arch_dir = assets_dir / arch
        arch_dir.mkdir(parents=True)
        (arch_dir / f"rootfs-{digest[:16]}.erofs").write_bytes(b"fake-rootfs")


def _find_capsem_share(expanded_pkg: Path) -> Path:
    matches = list(expanded_pkg.rglob("usr/local/share/capsem"))
    assert len(matches) == 1, f"expected one capsem share payload, found {matches}"
    return matches[0]


def test_macos_pkg_payload_is_closed_and_manifest_only_for_assets(tmp_path: Path) -> None:
    app = tmp_path / "Capsem.app"
    bin_dir = tmp_path / "bin"
    assets_dir = tmp_path / "assets"
    manifest = tmp_path / "manifest.json"

    version = "9.9.9-test"
    _seed_app(app, version)
    _seed_binaries(bin_dir)
    _seed_manifest_and_local_assets(manifest, assets_dir)

    output_pkg = load_paths(REPO_ROOT).stage("packages") / f"Capsem-{version}.pkg"
    output_pkg.unlink(missing_ok=True)
    try:
        res = subprocess.run(
            [
                str(SCRIPT),
                "--manifest",
                manifest.resolve().as_uri(),
                str(app),
                str(bin_dir),
                str(assets_dir),
                version,
            ],
            cwd=tmp_path,
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert res.returncode == 0, (
            f"build-pkg.sh failed: stdout={res.stdout!r} stderr={res.stderr!r}"
        )
        assert output_pkg.is_file()

        expanded = tmp_path / "expanded"
        subprocess.run(
            ["pkgutil", "--expand-full", str(output_pkg), str(expanded)],
            check=True,
            capture_output=True,
            text=True,
        )
        share = _find_capsem_share(expanded)
        app_payloads = list(expanded.rglob("Applications/Capsem.app"))
        assert app_payloads, "Capsem.app missing from package payload"
        app_info = plistlib.loads(
            (app_payloads[0] / "Contents" / "Info.plist").read_bytes()
        )
        assert app_info["CFBundleShortVersionString"] == version
        package_infos = list(expanded.rglob("PackageInfo"))
        assert len(package_infos) == 1, package_infos
        package_info = ET.parse(package_infos[0]).getroot()
        relocatable_bundles = package_info.findall("./relocate/bundle")
        assert relocatable_bundles == [], (
            "PackageKit bundle relocation must be disabled so an existing "
            "build-output Capsem.app cannot redirect installation away from "
            f"/Applications: {relocatable_bundles}"
        )
        assert len(list(expanded.rglob("install-manifest"))) == 1

        assets = share / "assets"
        assert sorted(path.name for path in assets.iterdir()) == ["manifest-metadata.json"]
        assert not (assets / "manifest.json").exists()
        origin = json.loads((assets / "manifest-metadata.json").read_text())
        assert origin["schema"] == "capsem.manifest_metadata.v1"
        assert origin["origin"] == "package"
        assert origin["manifest_url"] == manifest.resolve().as_uri()
        assert origin["channel"] == "corp"
        assert origin["channel_kind"] == "corporate"
        assert origin["channel_locked"] is True
        assert "fetched_at" in origin
        assert "packaged_at" in origin
        assert origin["package_version"] == version
        assert "snapshot_sha256" not in origin

        for name in REQUIRED_BINARIES:
            assert (share / "bin" / name).is_file()

        unexpected = []
        for path in share.rglob("*"):
            rel = path.relative_to(share).as_posix()
            if path.is_dir():
                continue
            if rel.startswith("bin/") and rel.removeprefix("bin/") in REQUIRED_BINARIES:
                continue
            if rel == "assets/manifest-metadata.json":
                continue
            if rel in {"entitlements.plist", "virtualization-roles"}:
                continue
            unexpected.append(rel)

        assert unexpected == []
    finally:
        output_pkg.unlink(missing_ok=True)


def test_macos_pkg_rejects_retired_keychain_payload_binaries(tmp_path: Path) -> None:
    app = tmp_path / "Capsem.app"
    bin_dir = tmp_path / "bin"
    assets_dir = tmp_path / "assets"
    manifest = tmp_path / "manifest.json"

    _seed_app(app, "9.9.11-keychain-test")
    _seed_binaries(bin_dir)
    _seed_manifest_and_local_assets(manifest, assets_dir)
    (bin_dir / "capsem-service").write_text(
        "#!/bin/sh\n"
        "echo 'stale helper still opens org.capsem.credentials from the default keychain'\n"
    )
    (bin_dir / "capsem-service").chmod(0o755)

    version = "9.9.11-keychain-test"
    output_pkg = load_paths(REPO_ROOT).stage("packages") / f"Capsem-{version}.pkg"
    output_pkg.unlink(missing_ok=True)
    try:
        res = subprocess.run(
            [
                str(SCRIPT),
                "--manifest",
                manifest.resolve().as_uri(),
                str(app),
                str(bin_dir),
                str(assets_dir),
                version,
            ],
            cwd=tmp_path,
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert res.returncode != 0
        combined = res.stdout + res.stderr
        assert "retired native Keychain credential-store marker" in combined
        assert "capsem-service" in combined
        assert "org.capsem.credentials" in combined
        assert not output_pkg.exists()
    finally:
        output_pkg.unlink(missing_ok=True)


def test_macos_pkg_rejects_bare_manifest_path(tmp_path: Path) -> None:
    app = tmp_path / "Capsem.app"
    bin_dir = tmp_path / "bin"
    assets_dir = tmp_path / "assets"
    manifest = tmp_path / "manifest.json"

    version = "9.9.12-bare-path-test"
    _seed_app(app, version)
    _seed_binaries(bin_dir)
    _seed_manifest_and_local_assets(manifest, assets_dir)

    res = subprocess.run(
        [
            str(SCRIPT),
            "--manifest",
            str(manifest),
            str(app),
            str(bin_dir),
            str(assets_dir),
            "9.9.12-bare-path-test",
        ],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=60,
    )

    assert res.returncode != 0
    assert "manifest must be a URL" in (res.stdout + res.stderr)


def test_macos_pkg_rejects_app_version_mismatch(tmp_path: Path) -> None:
    app = tmp_path / "Capsem.app"
    bin_dir = tmp_path / "bin"
    assets_dir = tmp_path / "assets"
    manifest = tmp_path / "manifest.json"

    _seed_app(app, "9.9.13-version-mismatch-actual")
    _seed_binaries(bin_dir)
    _seed_manifest_and_local_assets(manifest, assets_dir)

    version = "9.9.13-version-mismatch-expected"
    result = subprocess.run(
        [
            str(SCRIPT),
            "--manifest",
            manifest.resolve().as_uri(),
            str(app),
            str(bin_dir),
            str(assets_dir),
            version,
        ],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=60,
    )

    assert result.returncode != 0
    assert "Capsem.app CFBundleShortVersionString mismatch" in result.stderr


def test_macos_pkg_remote_manifest_override_records_source_only(tmp_path: Path) -> None:
    app = tmp_path / "Capsem.app"
    bin_dir = tmp_path / "bin"
    assets_dir = tmp_path / "assets"
    version = "9.9.10-remote-test"
    _seed_app(app, version)
    _seed_binaries(bin_dir)
    assets_dir.mkdir()

    output_pkg = load_paths(REPO_ROOT).stage("packages") / f"Capsem-{version}.pkg"
    output_pkg.unlink(missing_ok=True)
    try:
        manifest_url = "https://release.example.invalid/corp-manifest.json"
        res = subprocess.run(
            [
                str(SCRIPT),
                "--manifest",
                manifest_url,
                str(app),
                str(bin_dir),
                str(assets_dir),
                version,
            ],
            cwd=tmp_path,
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert res.returncode == 0, (
            f"build-pkg.sh failed: stdout={res.stdout!r} stderr={res.stderr!r}"
        )
        assert output_pkg.is_file()

        expanded = tmp_path / "expanded-remote"
        subprocess.run(
            ["pkgutil", "--expand-full", str(output_pkg), str(expanded)],
            check=True,
            capture_output=True,
            text=True,
        )
        assets = _find_capsem_share(expanded) / "assets"
        assert sorted(path.name for path in assets.iterdir()) == ["manifest-metadata.json"]
        assert not (assets / "manifest.json").exists()
        origin = json.loads((assets / "manifest-metadata.json").read_text())
        assert origin["schema"] == "capsem.manifest_metadata.v1"
        assert origin["origin"] == "package"
        assert origin["manifest_url"] == manifest_url
        assert origin["channel"] == "corp"
        assert origin["channel_kind"] == "corporate"
        assert origin["channel_locked"] is True
        assert "fetched_at" in origin
        assert "packaged_at" in origin
        assert origin["package_version"] == version
        assert "snapshot_sha256" not in origin
    finally:
        output_pkg.unlink(missing_ok=True)


def test_macos_pkg_rejects_remote_http_manifest_authority(tmp_path: Path) -> None:
    app = tmp_path / "Capsem.app"
    bin_dir = tmp_path / "bin"
    assets_dir = tmp_path / "assets"
    version = "9.9.11-http-authority-test"
    _seed_app(app, version)
    _seed_binaries(bin_dir)
    assets_dir.mkdir()

    output_pkg = load_paths(REPO_ROOT).stage("packages") / f"Capsem-{version}.pkg"
    output_pkg.unlink(missing_ok=True)
    try:
        result = subprocess.run(
            [
                str(SCRIPT),
                "--manifest",
                "http://192.0.2.1/assets/corp/manifest.json",
                str(app),
                str(bin_dir),
                str(assets_dir),
                version,
            ],
            cwd=tmp_path,
            capture_output=True,
            text=True,
            timeout=60,
        )

        assert result.returncode != 0
        assert "HTTPS" in result.stderr
        assert not output_pkg.exists()
    finally:
        output_pkg.unlink(missing_ok=True)
