"""Contracts for the clean-macOS Tart installed-package gate."""

from __future__ import annotations

import errno
import hashlib
import importlib.util
import json
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

PROJECT_ROOT = Path(__file__).resolve().parents[3]
MACOS_PACKAGING = PROJECT_ROOT / "build_system" / "packaging" / "macos"
HARNESS = MACOS_PACKAGING / "macos_tart_glowup.py"
GLOWUP = MACOS_PACKAGING / "macos_release_glowup.py"
GUEST = MACOS_PACKAGING / "macos_tart_guest.sh"
GUEST_REGRESSIONS = MACOS_PACKAGING / "macos-tart-regression-probes.sh"
GUEST_SUPPORT = MACOS_PACKAGING / "macos_tart_transition_support.py"
HOST_BOOT = MACOS_PACKAGING / "prove-macos-package-boot.sh"
INSTALLED_WINTERFELL = (
    PROJECT_ROOT / "build_system" / "scripts" / "build" / "run-installed-winterfell.py"
)
NATIVE_REPORT_CHECK = (
    PROJECT_ROOT / "build_system" / "scripts" / "build" / "check-macos-native-glowup.py"
)
INSTALLED_WINTERFELL_IMPLEMENTATION = (
    PROJECT_ROOT / "build_system/builder/image/tools/build/run_installed_winterfell.py"
)
NATIVE_REPORT_CHECK_IMPLEMENTATION = (
    PROJECT_ROOT / "build_system/builder/image/tools/build/check_macos_native_glowup.py"
)
LOCAL_PACKAGE_BUILD = MACOS_PACKAGING / "build-test-macos-package.sh"
LOCAL_SIGNING = PROJECT_ROOT / "scripts" / "macos_signing.py"
RELEASE_WORKFLOW = PROJECT_ROOT / ".github" / "workflows" / "release.yaml"
PINNED_TART_IMAGE = (
    "ghcr.io/cirruslabs/macos-sequoia-base"
    "@sha256:fdd8b72a6ee46fc8ad35dc1b9f3b1f162b6607b82a584947d20bb28d3dcb99ed"
)


def _gate_labels(name: str = "candidate") -> tuple[str, ...]:
    """Every step of a command's plan, in graph order. See `helpers.gate`."""
    import sys as _sys

    _sys.path.insert(0, str(PROJECT_ROOT / "tests"))
    from helpers.gate import gate_labels

    return gate_labels(name)


def _gate_issues(name: str | None = None) -> str:
    """Everything the gate would issue, with real argv. See `helpers.gate`."""
    import sys as _sys

    _sys.path.insert(0, str(PROJECT_ROOT / "tests"))
    from helpers.gate import gate_issues

    return gate_issues(name)


def _load_script(path: Path, name: str):
    assert path.is_file(), f"missing script: {path}"
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    search_paths = (str(path.parent), str(PROJECT_ROOT / "scripts"))
    for search_path in reversed(search_paths):
        sys.path.insert(0, search_path)
    try:
        spec.loader.exec_module(module)
    finally:
        for search_path in search_paths:
            sys.path.remove(search_path)
    return module


def _load_harness():
    return _load_script(HARNESS, "macos_tart_glowup")


def _load_glowup():
    return _load_script(GLOWUP, "macos_release_glowup")


def test_tart_commands_are_headless_isolated_and_share_only_gate_inputs(
    tmp_path: Path,
) -> None:
    module = _load_harness()
    share = tmp_path / "share"
    asset_share = tmp_path / "asset-share"

    assert module.tart_run_command(
        "capsem-glowup-123",
        share,
        asset_share,
    ) == [
        "tart",
        "run",
        "--no-graphics",
        f"--dir=capsem-release:{share}",
        f"--dir=capsem-assets:{asset_share}",
        "capsem-glowup-123",
    ]
    assert module.tart_clone_command(
        PINNED_TART_IMAGE,
        "capsem-glowup-123",
    ) == [
        "tart",
        "clone",
        PINNED_TART_IMAGE,
        "capsem-glowup-123",
    ]
    assert module.tart_ip_command("capsem-glowup-123") == [
        "tart",
        "ip",
        "capsem-glowup-123",
        "--wait",
        "300",
    ]
    assert module.cache_control_command("preflight") == [
        "uv",
        "run",
        "--project",
        str(PROJECT_ROOT / "build_system"),
        "--frozen",
        "capsem-cache",
        "--repository",
        str(PROJECT_ROOT),
        "prune",
        "tart",
        "--apply",
        "--reason",
        "preflight",
    ]


def test_tart_harness_uses_the_declared_storage_policy() -> None:
    module = _load_harness()

    assert module.DEFAULT_IMAGE == PINNED_TART_IMAGE
    assert module.OWNED_VM_PREFIX == "capsem-glowup-"


def test_tart_ssh_command_uses_quick_start_noninteractive_contract() -> None:
    module = _load_harness()

    command = module.ssh_command("192.168.64.7", ["uname", "-a"])

    assert command[:3] == ["sshpass", "-p", "admin"]
    assert "StrictHostKeyChecking=no" in command
    assert "UserKnownHostsFile=/dev/null" in command
    assert "ConnectTimeout=10" in command
    assert "NumberOfPasswordPrompts=1" in command
    assert "IdentitiesOnly=yes" in command
    assert "PreferredAuthentications=password" in command
    assert "PubkeyAuthentication=no" in command
    assert "admin@192.168.64.7" in command
    assert command[-2:] == ["uname", "-a"]


def test_guest_command_retries_only_before_authenticated_execution() -> None:
    module = _load_harness()
    calls: list[list[str]] = []
    sleeps: list[float] = []
    results = iter(
        [
            subprocess.CompletedProcess(
                ["ssh"],
                255,
                "",
                "Permission denied (publickey,password).",
            ),
            subprocess.CompletedProcess(
                ["ssh"],
                0,
                f"{module.AUTHENTICATED_SENTINEL}\nGUEST PASSED\n",
                "",
            ),
        ]
    )

    def run(command: list[str], **_: object) -> subprocess.CompletedProcess[str]:
        calls.append(command)
        return next(results)

    completed = module.run_authenticated_guest(
        "192.168.64.7",
        "bash /guest.sh",
        run=run,
        sleep=sleeps.append,
    )

    assert len(calls) == 2
    assert sleeps == [2]
    assert completed.stdout == "GUEST PASSED\n"
    assert module.AUTHENTICATED_SENTINEL in calls[0][-1]


def test_guest_command_never_retries_after_authenticated_execution() -> None:
    module = _load_harness()
    calls = 0

    def run(command: list[str], **_: object) -> subprocess.CompletedProcess[str]:
        nonlocal calls
        calls += 1
        return subprocess.CompletedProcess(
            command,
            255,
            f"{module.AUTHENTICATED_SENTINEL}\npartial install evidence\n",
            "guest command failed",
        )

    with pytest.raises(subprocess.CalledProcessError) as error:
        module.run_authenticated_guest(
            "192.168.64.7",
            "bash /guest.sh",
            run=run,
            sleep=lambda _: None,
        )

    assert calls == 1
    assert error.value.stdout == "partial install evidence\n"


def test_guest_command_fails_closed_without_authenticated_marker() -> None:
    module = _load_harness()

    def run(command: list[str], **_: object) -> subprocess.CompletedProcess[str]:
        return subprocess.CompletedProcess(command, 0, "unexpected output\n", "")

    with pytest.raises(RuntimeError, match="without proving guest-command authentication"):
        module.run_authenticated_guest(
            "192.168.64.7",
            "bash /guest.sh",
            run=run,
            sleep=lambda _: None,
        )


def test_ip_wait_fails_immediately_when_tart_runner_exits() -> None:
    module = _load_harness()

    class ExitedRunner:
        def poll(self) -> int:
            return 64

    with pytest.raises(RuntimeError, match=r"runner exited before boot.*proof/tart-run\.log"):
        module.wait_for_guest_ip("capsem-glowup-123", ExitedRunner(), Path("proof/tart-run.log"))


@pytest.mark.parametrize(
    "script",
    [
        "serve-release-test-root.py",
        "verify-installed-release.py",
        "release_transition.py",
        "macos_tart_transition_support.py",
    ],
)
def test_staged_guest_commands_need_no_checkout_or_installed_packages(
    tmp_path: Path,
    script: str,
) -> None:
    share = tmp_path / "share"
    _load_harness().stage_guest_scripts(PROJECT_ROOT, share)

    result = subprocess.run(
        [sys.executable, "-S", str(share / script), "--help"],
        cwd=tmp_path,
        env={},
        capture_output=True,
        text=True,
        check=False,
        timeout=10,
    )

    assert result.returncode == 0, result.stdout + result.stderr
    assert "usage:" in result.stdout


def test_tart_share_inputs_are_copied_not_hard_linked(tmp_path: Path) -> None:
    _load_harness()
    from macos_candidate_content import stage_file
    source = tmp_path / "source"
    destination = tmp_path / "destination"
    source.write_text("release input\n")
    source.chmod(0o755)

    stage_file(source, destination)

    assert destination.read_bytes() == source.read_bytes()
    assert destination.stat().st_ino != source.stat().st_ino
    assert destination.stat().st_mode & 0o777 == 0o755


def test_asset_staging_copies_across_filesystems(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    module = _load_glowup()
    source = tmp_path / "source"
    destination = tmp_path / "destination"
    source.write_bytes(b"immutable candidate asset")

    def cross_device_link(_source: Path, _destination: Path) -> None:
        raise OSError(errno.EXDEV, "cross-device link")

    monkeypatch.setattr(module.os, "link", cross_device_link)
    module.hardlink_or_copy(source, destination)

    assert destination.read_bytes() == source.read_bytes()
    assert destination.stat().st_ino != source.stat().st_ino


def test_asset_staging_does_not_mask_non_cross_filesystem_errors(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    module = _load_glowup()
    source = tmp_path / "source"
    destination = tmp_path / "destination"
    source.write_bytes(b"immutable candidate asset")

    def denied_link(_source: Path, _destination: Path) -> None:
        raise PermissionError(errno.EACCES, "permission denied")

    monkeypatch.setattr(module.os, "link", denied_link)
    with pytest.raises(PermissionError):
        module.hardlink_or_copy(source, destination)


def test_local_tart_report_disclaims_signing_and_gatekeeper() -> None:
    module = _load_harness()

    capabilities = module.local_tart_capabilities()

    assert capabilities["signed"] is False
    assert capabilities["gatekeeper"] is False


def test_guest_installs_and_verifies_the_exact_shared_package() -> None:
    source = GUEST.read_text()

    assert 'PKG="${4:?missing exact package path}"' in source
    assert 'test ! -e "/Applications/Capsem.app"' in source
    assert 'test ! -e "$CAPSEM_HOME"' in source
    assert "/usr/sbin/installer -pkg" in source
    assert "pkgutil --pkg-info com.capsem.pkg" in source
    assert "/Applications/Capsem.app" in source
    assert 'CAPSEM_BIN_DIR="$CAPSEM_HOME/bin"' in source
    assert "verify-installed-release.py" in source
    assert "--metadata-manifest-url" in source
    assert "install-manifest-request.sh" in source
    assert "--artifact" in source
    assert "--platform macos" in source
    assert "--architecture arm64" in source
    assert "capsem.release_glowup.guest.v1" in GUEST_SUPPORT.read_text()
    assert "macos-install-user-request.sh" in source
    assert "capsem status" in source
    for binary in (
        "capsem",
        "capsem-service",
        "capsem-process",
        "capsem-ledger",
        "capsem-proxy",
        "capsem-tui",
        "capsem-mcp-aggregator",
        "capsem-mcp-builtin",
        "capsem-gateway",
        "capsem-tray",
        "capsem-admin",
        "capsem-mock-server",
    ):
        assert binary in source


def test_guest_activates_update_then_rejects_both_adversarial_candidates() -> None:
    source = GUEST.read_text() + GUEST_REGRESSIONS.read_text()
    glowup = GLOWUP.read_text()

    assert 'TAMPERED_MANIFEST="$SHARE/tampered-manifest.json"' in source
    assert 'UPDATED_MANIFEST="$SHARE/updated-manifest.json"' in source
    assert 'INCOMPATIBLE_MANIFEST="$SHARE/incompatible-manifest.json"' in source
    assert 'ORIGINAL_MANIFEST="$SHARE/original-manifest.json"' in source
    assert 'GUEST_RELEASE_ROOT = "http://127.0.0.1:' in glowup
    assert "file:///Volumes/My%20Shared%20Files/capsem-release/candidate" not in glowup
    assert "serve-release-test-root.py" in source
    assert source.index("start_release_http_server") < source.index(
        "=== Installing exact shared package ==="
    )
    assert "CAPSEM_AUTOMATIC_UPDATE_INITIAL_DELAY_SECS" in source
    assert "CAPSEM_AUTOMATIC_UPDATE_POLL_SECS" in source
    assert "com.capsem.service.plist.before-glowup" in source
    assert 'launchctl bootout "gui/$(id -u)" "$SERVICE_PLIST"' in source
    assert 'launchctl bootstrap "gui/$(id -u)" "$SERVICE_PLIST"' in source
    assert "launchctl kickstart -k" in source
    assert 'release_transition.py"' in source
    assert "candidate-manifest-sha256" in source
    assert "automatic release update failed" not in source
    assert "runtime_only activated" in source
    assert "incompatible_runtime" in source
    assert "manifest-before-rejection.json" in source
    assert "manifest-metadata-before-rejection.json" in source
    assert "assert-url" in source
    assert 'STATUS_OUTPUT=$("$CAPSEM" status 2>/dev/null || true)' in source
    assert "preserved-installed-evidence.json" in source
    assert "tamper-rejection-evidence.json" in source
    assert "incompatible-rejection-evidence.json" in source
    assert "fresh-transition-evidence.json" in source
    assert "update-transition-evidence.json" in source


def test_tart_harness_requires_preserved_rejection_evidence() -> None:
    source = HARNESS.read_text()

    assert '"--tampered-manifest-file"' in source
    assert '"--updated-manifest-file"' in source
    assert '"--incompatible-manifest-file"' in source
    assert "stage_tart_inputs(args, package, manifest_file, asset_share, candidate_files)" in source
    staging = (MACOS_PACKAGING / "macos_candidate_content.py").read_text()
    assert '"tampered-manifest.json"' in staging
    assert '"original-manifest.json"' in staging
    assert 'guest_report["preserved_installed"]' in source
    assert 'guest_report["tamper_rejection"]' in source
    assert 'guest_report["update_transition"]' in source
    assert 'guest_report["incompatible_rejection"]' in source


def test_macos_glowup_stages_complete_candidates_without_mutating_authority(
    tmp_path: Path,
) -> None:
    module = _load_glowup()
    package = tmp_path / "Capsem-1.2.3.pkg"
    package.write_bytes(b"exact macOS package")
    digest = hashlib.sha256(package.read_bytes()).hexdigest()
    manifest_path = tmp_path / "manifest.json"
    manifest = {
        "channel": "nightly",
        "packages": [
            {
                "name": package.name,
                "version": "1.2.3",
                "platform": "macos",
                "architecture": "arm64",
                "bytes": package.stat().st_size,
                "status": "current",
                "digest": {"sha256": digest},
            }
        ],
        "runtime": {
            "revision": "1.2.3-0123456789ab",
            "status": "current",
            "architectures": [
                {
                    "architecture": "arm64",
                    "images": [
                        {
                            "kind": "rootfs",
                            "status": "current",
                            "digest": {"sha256": "a" * 64},
                        }
                    ],
                }
            ],
        },
    }
    original = json.dumps(manifest, indent=2, sort_keys=True) + "\n"
    manifest_path.write_text(original)
    candidates = module.stage_transition_candidates(manifest_path, tmp_path / "transitions")

    assert manifest_path.read_text() == original
    updated = json.loads(candidates.updated.read_text())
    tampered = json.loads(candidates.tampered.read_text())
    incompatible = json.loads(candidates.incompatible.read_text())
    assert tampered["packages"] == manifest["packages"]
    assert updated["runtime"] != manifest["runtime"]
    assert tampered["runtime"]["architectures"][0]["images"][0]["digest"]["sha256"] != "a" * 64
    assert incompatible["runtime"]["min_capsem_version"] == "9999.0.0"


def test_macos_glowup_finalizes_shared_transition_report(tmp_path: Path) -> None:
    module = _load_glowup()
    package = tmp_path / "Capsem-1.2.3.pkg"
    package.write_bytes(b"exact macOS package")
    artifact = module.ArtifactIdentity.from_path(
        package,
        version="1.2.3",
        platform="macos",
        architecture="arm64",
    )
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(
        json.dumps(
            {
                "channel": "nightly",
                "packages": [
                    {
                        **artifact.as_report(),
                        "status": "current",
                        "digest": {"sha256": artifact.sha256},
                    }
                ],
                "runtime": {
                    "revision": "1.2.3-0123456789ab",
                    "status": "current",
                    "architectures": [
                        {
                            "architecture": "arm64",
                            "images": [
                                {
                                    "kind": "rootfs",
                                    "digest": {"sha256": "a" * 64},
                                }
                            ],
                        }
                    ],
                },
            },
            sort_keys=True,
        )
    )
    installed = {
        "package_version": "1.2.3",
        "channel": "nightly",
        "manifest_url": "file:///candidate/assets/nightly/manifest.json",
        "package_receipt": True,
        "binary_cohort": True,
        "installed": True,
        "running": True,
        "service": "ok",
        "gateway": "ok",
    }
    report_path = tmp_path / "report.json"
    candidates = module.stage_transition_candidates(manifest_path, tmp_path / "transitions")
    manifest_sha256 = hashlib.sha256(manifest_path.read_bytes()).hexdigest()
    updated_sha256 = hashlib.sha256(candidates.updated.read_bytes()).hexdigest()

    def verdict(kind: str, result: str, digest: str) -> dict[str, object]:
        row: dict[str, object] = {
            "schema": "capsem.release_transition_verdict.v1",
            "kind": kind,
            "result": result,
            "source": installed["manifest_url"],
            "candidate_manifest_sha256": digest,
            "fetched": True,
            "installed_manifest_sha256": digest if result == "activated" else updated_sha256,
            "preserved_previous": result == "rejected",
            "fetch_event": "release_candidate_fetched",
            "terminal_event": f"release_candidate_{result}",
        }
        if result == "rejected":
            row["previous_manifest_sha256"] = updated_sha256
        return row

    fresh_verdict = verdict("fresh_install", "activated", manifest_sha256)
    update_verdict = verdict("runtime_only", "activated", updated_sha256)
    tamper_verdict = verdict(
        "tampered_artifact",
        "rejected",
        hashlib.sha256(candidates.tampered.read_bytes()).hexdigest(),
    )
    incompatible_verdict = verdict(
        "incompatible_runtime",
        "rejected",
        hashlib.sha256(candidates.incompatible.read_bytes()).hexdigest(),
    )
    report_path.write_text(
        json.dumps(
            {
                "schema": "capsem.release_glowup.v1",
                "adapter": "macos-tart-launchd",
                "artifact": artifact.as_report(),
                "installed": installed,
                "capabilities": {
                    "native_install": True,
                    "package_receipt": True,
                    "launchd": True,
                },
                "adapter_evidence": {
                    "guest": {},
                    "preserved_installed": installed,
                    "fresh_transition": fresh_verdict,
                    "update_transition": update_verdict,
                    "tamper_rejection": tamper_verdict,
                    "incompatible_rejection": incompatible_verdict,
                },
            }
        )
    )
    physical_path = tmp_path / "physical.json"
    physical_path.write_text(
        json.dumps(
            {
                "package_sha256": artifact.sha256,
                "guest_vm_booted": True,
                "full_doctor": True,
                "installed_winterfell": True,
                "persistent_pin_resume": True,
            }
        )
    )

    report = module.finalize_native_report(
        report_path=report_path,
        physical_report_path=physical_path,
        manifest_path=manifest_path,
        candidates=candidates,
        package=package,
        version="1.2.3",
        channel="nightly",
    )

    assert report["transition_scope"] == ["fresh_install", "runtime_only", "tamper_rejection"]
    assert [row["kind"] for row in report["transitions"]] == report["transition_scope"]
    assert report["transitions"][-1]["preserved_previous"] is True


def test_physical_mac_boots_a_guest_from_the_exact_package_payload() -> None:
    source = HOST_BOOT.read_text()

    assert "pkgutil --expand-full" in source
    assert "build_system/scripts/test/simulate-install.sh" in source
    assert "build_system/scripts/test/prove-installed-shell.py" in source
    assert "CAPSEM_MACOS_PACKAGE_VM_BOOT_OK" in source
    assert '"$CAPSEM_HOME_DIR/bin/capsem" doctor' in source
    assert "build_system/scripts/build/run-installed-winterfell.py" in source
    assert '"full_doctor": True' in source
    assert '"installed_winterfell": True' in source
    assert '"guest_vm_booted": True' in source


def test_physical_mac_preserves_doctor_and_winterfell_failures() -> None:
    source = HOST_BOOT.read_text()

    assert 'DOCTOR_LOG="$WORK_ROOT/doctor.log"' in source
    assert 'WINTERFELL_LOG="$WORK_ROOT/winterfell.log"' in source
    assert "DOCTOR_STATUS=$?" in source
    assert "WINTERFELL_STATUS=$?" in source
    assert 'cat "$DOCTOR_LOG" >&2' in source
    assert 'cat "$WINTERFELL_LOG" >&2' in source
    assert '"passed": status == 0' in source
    assert 'exit "$DOCTOR_STATUS"' in source
    assert 'exit "$WINTERFELL_STATUS"' in source


def test_macos_glowup_requires_physical_doctor_and_winterfell_evidence() -> None:
    source = GLOWUP.read_text()

    assert "validate_physical_evidence(physical_report, artifact.sha256)" in source
    assert 'capabilities["full_doctor"] = True' in source
    assert 'capabilities["installed_winterfell"] = True' in source


def test_native_report_check_rejects_any_missing_full_probe(tmp_path: Path) -> None:
    module = _load_script(NATIVE_REPORT_CHECK_IMPLEMENTATION, "macos_native_report_check")
    cargo_toml = tmp_path / "Cargo.toml"
    cargo_toml.write_text('[workspace.package]\nversion = "1.2.3"\n')
    report_path = tmp_path / "report.json"
    report = {
        "schema": "capsem.release_glowup.v1",
        "adapter": "macos-tart-launchd",
        "artifact": {"version": "1.2.3", "sha256": "a" * 64},
        "capabilities": dict.fromkeys(module.REQUIRED_CAPABILITIES, True),
        "adapter_evidence": {
            "physical_vz": {
                "package_sha256": "a" * 64,
                "guest_vm_booted": True,
                "full_doctor": True,
                "installed_winterfell": True,
                "persistent_pin_resume": True,
            }
        },
        "transition_scope": ["fresh_install", "runtime_only", "tamper_rejection"],
        "transitions": [
            {
                "kind": "fresh_install",
                "result": "activated",
                "before": None,
                "after": {
                    "channel": "stable",
                    "manifest_sha256": "b" * 64,
                    "package_version": "1.2.3",
                    "package_sha256": "a" * 64,
                    "runtime_sha256": "c" * 64,
                },
                "probes": {"doctor": True, "winterfell": True},
                "preserved_previous": False,
            },
            {
                "kind": "runtime_only",
                "result": "activated",
                "before": {
                    "channel": "stable",
                    "manifest_sha256": "b" * 64,
                    "package_version": "1.2.3",
                    "package_sha256": "a" * 64,
                    "runtime_sha256": "c" * 64,
                },
                "after": {
                    "channel": "stable",
                    "manifest_sha256": "d" * 64,
                    "package_version": "1.2.3",
                    "package_sha256": "a" * 64,
                    "runtime_sha256": "e" * 64,
                },
                "probes": {"doctor": True, "winterfell": True},
                "preserved_previous": False,
            },
            {
                "kind": "tamper_rejection",
                "result": "rejected",
                "before": {
                    "channel": "stable",
                    "manifest_sha256": "d" * 64,
                    "package_version": "1.2.3",
                    "package_sha256": "a" * 64,
                    "runtime_sha256": "e" * 64,
                },
                "after": {
                    "channel": "stable",
                    "manifest_sha256": "d" * 64,
                    "package_version": "1.2.3",
                    "package_sha256": "a" * 64,
                    "runtime_sha256": "e" * 64,
                },
                "probes": {"doctor": True, "winterfell": True},
                "preserved_previous": True,
            },
        ],
    }
    report_path.write_text(json.dumps(report))

    module.validate_report(report_path, cargo_toml)
    report["capabilities"]["installed_winterfell"] = False
    report_path.write_text(json.dumps(report))
    with pytest.raises(module.NativeGlowupError, match="installed_winterfell"):
        module.validate_report(report_path, cargo_toml)
    report["capabilities"]["installed_winterfell"] = True
    report.pop("transitions")
    report_path.write_text(json.dumps(report))
    with pytest.raises(module.NativeGlowupError, match="transition"):
        module.validate_report(report_path, cargo_toml)


def test_installed_winterfell_runner_loads_without_pytest_path_side_effects() -> None:
    module = _load_script(INSTALLED_WINTERFELL_IMPLEMENTATION, "installed_winterfell_direct")

    assert module.WINTERFELL_TESTS == ("tests/capsem-installed/test_winterfell_gateway.py",)


def test_installed_winterfell_resolves_artifacts_from_an_isolated_interpreter(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("CAPSEM_REPOSITORY_ROOT", str(PROJECT_ROOT))
    result = subprocess.run(
        [
            sys.executable,
            "-I",
            "-c",
            "from capsem_builder.image.tools.build import run_installed_winterfell as probe; "
            "assert not probe._resolve_winterfell_artifact_roots({}).installed",
        ],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr


def test_installed_winterfell_does_not_write_pytest_state_to_source(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    module = _load_script(INSTALLED_WINTERFELL_IMPLEMENTATION, "installed_winterfell_cache")
    commands: list[list[str]] = []
    roots = SimpleNamespace(
        assets_dir=tmp_path / "assets",
        binary_dir=tmp_path / "bin",
    )
    monkeypatch.setattr(module, "_resolve_winterfell_artifact_roots", lambda _overrides: roots)

    def run(command: list[str], **_: object) -> subprocess.CompletedProcess[str]:
        commands.append(command)
        return subprocess.CompletedProcess(command, 0)

    monkeypatch.setattr(module.subprocess, "run", run)

    assert (
        module.main(
            [
                "--bin-dir",
                str(roots.binary_dir),
                "--assets-dir",
                str(roots.assets_dir),
                "--evidence-out",
                str(tmp_path / "evidence.json"),
                "--image-layout",
                str(tmp_path / "reference-layout"),
            ]
        )
        == 0
    )
    assert commands[0][3:5] == ["-o", f"cache_dir={tmp_path / '.pytest_cache'}"]


def test_tart_harness_promotes_guest_evidence_to_a_durable_report() -> None:
    source = HARNESS.read_text()

    assert 'final_report_path = work_dir / "report.json"' in source
    assert "final_report_path.write_text(rendered_report)" in source
    assert 'run_cache_control("macos-glowup-preflight")' in source
    assert '"macos-glowup-final"' in source


def test_bootstrap_doctor_and_canonical_gate_own_tart_without_polluting_smoke(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    bootstrap = (PROJECT_ROOT / "bootstrap.sh").read_text()
    doctor = (PROJECT_ROOT / "build_system" / "scripts" / "doctor" / "doctor-macos.sh").read_text()
    justfile = (PROJECT_ROOT / "justfile").read_text()

    assert "brew install cirruslabs/cli/tart cirruslabs/cli/sshpass" in bootstrap
    assert "brew trust --formula cirruslabs/cli/softnet" in bootstrap
    assert (
        'uv run --project build_system --frozen python "$SCRIPT_DIR/build_system/scripts/build/tart_readiness.py"'
        in bootstrap
    )
    assert "CAPSEM_GATE_COMMAND_SANDBOX_MODE" in bootstrap
    assert "authenticated outside-sandbox action" in bootstrap
    assert "tart --version" in doctor
    assert "sshpass" in doctor
    assert (
        'uv run --project build_system --frozen python "$PROJECT_ROOT/build_system/scripts/build/tart_readiness.py"'
        in doctor
    )
    assert "CAPSEM_GATE_COMMAND_SANDBOX_MODE" not in doctor
    assert "CAPSEM_SKIP_TART_CHECK" in doctor
    assert "test-macos-install:" not in justfile
    from capsem_builder.gate import config as gate_config

    assert gate_config.load(PROJECT_ROOT).modules.macos_glowup_script.endswith(
        "macos_release_glowup.py"
    )
    # This contract describes the macOS plan even when the portable release
    # contracts are being exercised on Linux. The Linux plan correctly omits
    # Tart because it cannot execute that host-only proof.
    monkeypatch.setattr("capsem_builder.gate.host.system", lambda: "Darwin")
    monkeypatch.setattr("capsem_builder.gate.host.machine", lambda: "arm64")
    # The recipe is a dispatch and the ordering is an edge in the plan: the
    # bootstrap that installs Tart runs before anything that needs it.
    labels = _gate_labels("candidate")
    assert labels.index("prepare.bootstrap") < labels.index("prepare.tart-readiness")
    assert labels.index("prepare.tart-readiness") < min(
        index for index, label in enumerate(labels) if label.startswith("glowup.")
    )

    # And the whole gate is the only thing that boots a Tart VM -- `just smoke`
    # dispatches a different command, whose plan cannot reach the script.
    issues = _gate_issues("candidate")
    assert "CAPSEM_SKIP_TART_CHECK=1" in issues
    candidate_doctors = [line for line in issues.splitlines() if "doctor-common.sh" in line]
    assert candidate_doctors
    assert all("CAPSEM_SKIP_TART_CHECK=1" in line for line in candidate_doctors)
    readiness = next(line for line in issues.splitlines() if "tart_readiness.py" in line)
    assert "--require-cache" in readiness
    assert "[outside kernel sandbox]" in readiness
    macos_glowup = next(line for line in issues.splitlines() if "macos_release_glowup.py" in line)
    assert "[outside kernel sandbox]" in macos_glowup
    config = gate_config.load(PROJECT_ROOT)
    content_root = Path(config.assets.test_root)
    assert "--content-root " in issues
    assert f"/{content_root}" in issues
    assert "macos_release_glowup.py" not in _gate_issues("test-fast")
    assert "tart" not in _gate_issues("test-fast").lower()


def test_standalone_glowup_owns_build_tart_install_and_physical_boot() -> None:
    source = GLOWUP.read_text()
    build = LOCAL_PACKAGE_BUILD.read_text()
    physical = HOST_BOOT.read_text()

    assert "config.install.local_macos_package_script" in source
    assert 'str(Path(__file__).resolve().parent / "macos_tart_glowup.py")' in source
    assert 'str(Path(__file__).resolve().parent / "prove-macos-package-boot.sh")' in source
    assert '"--content-root"' in source
    assert '"--assets-dir"' in source
    assert '"--config-root"' not in source
    assert '"$ROOT/assets"' not in build
    assert '"$ROOT/assets"' not in physical


def test_local_package_proof_uses_ad_hoc_payload_signing_without_release_keys() -> None:
    glowup = GLOWUP.read_text()
    build = LOCAL_PACKAGE_BUILD.read_text()
    guest = GUEST.read_text() + GUEST_REGRESSIONS.read_text()
    release = RELEASE_WORKFLOW.read_text()

    assert not LOCAL_SIGNING.exists()
    assert "macos_signing" not in glowup
    assert "ephemeral_signing_environment" not in glowup
    assert "private/apple-certificate" not in glowup
    assert "APPLE_SIGNING_IDENTITY" not in build
    assert "CAPSEM_INSTALLER_SIGNING_IDENTITY" not in build
    assert "--signing-identity" not in build
    assert "Developer ID Installer" not in build
    assert "codesign --verify --strict" in guest

    # Production publication still owns Developer ID signing and package proof.
    assert "APPLE_SIGNING_IDENTITY" in release
    assert "APPLE_INSTALLER_SIGNING_IDENTITY" in release
    assert "notarytool submit" in release
    assert "validate_apple_ticket --staple" in release
    assert 'pkgutil --check-signature "cache/target/packages/Capsem-$VERSION.pkg"' in release


def test_public_release_dispatch_recipe_is_gone() -> None:
    justfile = (PROJECT_ROOT / "justfile").read_text()
    listed = subprocess.run(
        ["just", "--list", "--unsorted"],
        cwd=PROJECT_ROOT,
        text=True,
        capture_output=True,
        check=True,
    ).stdout

    assert '\nrelease tag="" channel="stable":' not in f"\n{justfile}"
    assert "    release " not in listed
    assert "release-binaries" in listed
    assert "release-assets" in listed


def test_the_local_release_site_serves_the_runtime_blobs_where_the_service_fetches_them(
    tmp_path: Path,
) -> None:
    """An installed service repairs a missing asset from `<site>/assets/releases/
    <asset_version>/<arch>-<name>`, derived from its manifest URL: the 0.7 runtime
    document names no other asset base. The Tart guest's local site must serve the
    candidate's blobs there, or the asset-repair proof finds a 404."""
    spec = importlib.util.spec_from_file_location(
        "macos_candidate_content", MACOS_PACKAGING / "macos_candidate_content.py"
    )
    assert spec is not None and spec.loader is not None
    content = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(content)
    asset_share = tmp_path / "asset-share"
    (asset_share / "0.7.0-abc").mkdir(parents=True)
    (asset_share / "0.7.0-abc" / "arm64-vmlinuz").write_bytes(b"kernel")
    manifest = tmp_path / "manifest.json"
    manifest.write_text("{}")
    candidate = tmp_path / "share" / "candidate"

    content.stage_release_site(manifest, asset_share, candidate, "stable")

    assert (candidate / "assets" / "stable" / "manifest.json").read_text() == "{}"
    blob = candidate / "assets" / "releases" / "0.7.0-abc" / "arm64-vmlinuz"
    assert blob.read_bytes() == b"kernel"
    assert not blob.is_symlink()


def test_failure_diagnostics_capture_gateway_metadata_without_private_values(
    tmp_path: Path,
) -> None:
    module = _load_harness()
    calls: list[dict] = []

    def run(command: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        calls.append({"command": command, **kwargs})
        return subprocess.CompletedProcess(command, 0, "safe metadata", "")

    original = module.subprocess.run
    module.subprocess.run = run
    try:
        module.capture_guest_diagnostics("192.168.64.7", tmp_path)
    finally:
        module.subprocess.run = original
    assert len(calls) == 1 and calls[0]["timeout"] == 120
    command = calls[0]["command"]
    assert isinstance(command, list)
    script = command[-1]
    for path in (
        "$HOME/Library/Logs/capsem/gateway.log",
        "$HOME/.capsem/run/logs/gateway.log",
        "$HOME/.capsem/run/gateway.log",
    ):
        assert path in script
    assert "tail -c 65536" in script
    assert "stat -f" in script and "gateway.token" in script
    assert "/bin/true" in script and "/usr/bin/true" in script
    assert "test -x" in script
    assert 'cat "$marker"' not in script and 'cat "$file"' not in script
    assert "printenv" not in script and "security " not in script
    assert "credentials/" not in script
    assert (tmp_path / "guest-diagnostics.log").read_text().endswith("safe metadata\n")
