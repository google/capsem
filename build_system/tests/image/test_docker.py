"""Tests for Dockerfile generation and build execution from GuestImageConfig.

TDD: these tests define the expected behavior of docker.py before implementation.
Build execution tests mock run_cmd (single subprocess seam) -- no Docker needed.
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tomllib
from pathlib import Path
from typing import Any, ClassVar, cast
from unittest.mock import MagicMock, patch

import pytest
from capsem_builder.image import assetdependencies, guestbuilder
from capsem_builder.image.config import load_guest_config
from capsem_builder.image.docker import (
    BUILD_LEDGER_NAME,
    GUEST_BINARIES,
    ROOTFS_SCRIPTS,
    _append_build_ledger,
    _asset_tools_image,
    _cdx_validate_command,
    _cdxgen_command,
    _directory_tree_hash,
    _file_ledger_entry,
    _normalize_cyclonedx_obom,
    _rootfs_component_identity,
    _rootfs_config_input_record,
    _scanner_output_command,
    _validate_cyclonedx_obom,
    asset_dependency_tag,
    build_all_architectures,
    build_image,
    container_compile_agent,
    create_erofs,
    cross_compile_agent,
    detect_runtime,
    docker_build,
    experimental_erofs_build_config,
    export_container_fs,
    extract_kernel_assets,
    extract_software_inventory,
    generate_build_context,
    generate_checksums,
    generate_cyclonedx_obom,
    get_project_version,
    is_ci,
    materialize_asset_dependencies,
    prepare_build_context,
    render_dockerfile,
    require_asset_dependencies,
    run_cmd,
    sync_container_clock,
    validate_erofs_size,
    validate_rootfs_export,
)
from capsem_builder.image.models import (
    ErofsConfig,
    RootfsConfig,
)
from capsem_builder.policy.dockerpolicy import BuildNetwork, ContainerNetwork
from capsem_builder.release.obom import ObomSubject

PROJECT_ROOT = Path(__file__).resolve().parents[3]
EXACT_EROFS_BASE = "registry.example/debian@sha256:" + "e" * 64


def test_cdxgen_is_the_digest_verified_helper_binary(monkeypatch):
    monkeypatch.setenv("CAPSEM_CDXGEN_CMD", "npx --yes mutable-package")
    assert _cdxgen_command() == ["cdxgen"]


def test_cdx_validate_is_the_paired_digest_verified_helper_binary(monkeypatch):
    monkeypatch.setenv("CAPSEM_CDX_VALIDATE_CMD", "npx --yes mutable-validator")
    assert _cdx_validate_command() == ["cdx-validate"]


def test_scanner_output_handoff_is_executable_and_host_writable(tmp_path):
    output = tmp_path / "scanner-output.json"
    command = _scanner_output_command(
        [
            "sh",
            "-eu",
            "-c",
            "printf '%s\\n' '{\"scanner\":true}' > \"$1\"",
            "fixture-scanner",
            str(output),
        ],
        output_path=str(output),
    )

    subprocess.run(command, check=True)

    stat = output.stat()
    assert (stat.st_uid, stat.st_gid) == (os.getuid(), os.getgid())
    output.write_text('{"normalized":true}\n')
    assert json.loads(output.read_text()) == {"normalized": True}


def test_run_cmd_surfaces_captured_subprocess_stderr(monkeypatch, capsys):
    """Opaque Docker failures must retain the daemon's actual diagnosis."""
    failure = subprocess.CalledProcessError(
        125,
        ["docker", "run", "missing-image"],
        output="stdout evidence\n",
        stderr="Unable to find image 'missing-image' locally\n",
    )

    def fail(*_args, **_kwargs):
        raise failure

    monkeypatch.setattr(subprocess, "run", fail)

    with pytest.raises(subprocess.CalledProcessError) as raised:
        run_cmd(["docker", "run", "missing-image"], capture=True)

    assert raised.value is failure
    captured = capsys.readouterr()
    assert "stdout evidence" in captured.err
    assert "Unable to find image 'missing-image' locally" in captured.err


def test_software_inventory_records_the_runtime_debian_packages(tmp_path):
    dpkg = "runc\t1.1.5\tarm64\npython3\t3.11.2\tarm64\n"
    with patch(
        "capsem_builder.image.docker._container_output",
        side_effect=[dpkg],
    ) as container_output:
        extract_software_inventory(
            "docker",
            "capsem-rootfs-arm64",
            "linux/arm64",
            "arm64",
            tmp_path,
        )

    assert container_output.call_count == 1
    assert container_output.call_args.args[3].startswith("dpkg-query -W")
    inventory = json.loads((tmp_path / "software-inventory.json").read_text())
    assert inventory["schema"] == "capsem.runtime_software_inventory.v1"
    assert inventory["packages"] == [
        {"architecture": "arm64", "name": "python3", "source": "dpkg", "version": "3.11.2"},
        {"architecture": "arm64", "name": "runc", "source": "dpkg", "version": "1.1.5"},
    ]


# ---------------------------------------------------------------------------
# Fixtures
# ---------------------------------------------------------------------------


@pytest.fixture
def real_config(tmp_path):
    """Load the generated backend image spec used by Docker rendering tests."""
    return _runtime_guest_config(tmp_path)


@pytest.fixture
def rendered_arm64(real_config):
    return _rootfs_lineage(real_config, "arm64")


@pytest.fixture
def rendered_x86(real_config):
    return _rootfs_lineage(real_config, "x86_64")


def _rootfs_lineage(config, arch: str) -> str:
    """Rendered parent and sealed child, in their effective layer order."""
    return "\n".join(
        (
            render_dockerfile("Dockerfile.rootfs-dependencies.j2", config, arch),
            render_dockerfile("Dockerfile.rootfs.j2", config, arch),
        )
    )


def _runtime_guest_config(tmp_path: Path):
    """The workspace capsem-admin materializes: image config plus guest artifacts."""
    guest = tmp_path / "guest"
    shutil.copytree(PROJECT_ROOT / "config" / "docker" / "image", guest / "config")
    shutil.copytree(PROJECT_ROOT / "guest" / "artifacts", guest / "artifacts")
    return load_guest_config(guest)


def _seed_guest_rust_builder_inputs(repo_root: Path, config) -> None:
    for relative in (
        config.build.guest_rust_builder.dockerfile,
        *config.build.guest_rust_builder.identity_inputs,
    ):
        destination = repo_root / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(PROJECT_ROOT / relative, destination)


# ---------------------------------------------------------------------------
# Rootfs: basic rendering
# ---------------------------------------------------------------------------


class TestRenderRootfs:
    """Rootfs Dockerfile renders correctly for both architectures."""

    def test_arm64_from_line(self, real_config, rendered_arm64):
        assert rendered_arm64.count("FROM ${BASE}") == 2
        assert "FROM --platform=" not in rendered_arm64

    def test_x86_64_from_line(self, real_config, rendered_x86):
        assert rendered_x86.count("FROM ${BASE}") == 2
        assert "FROM --platform=" not in rendered_x86

    def test_apt_packages_present(self, real_config, rendered_arm64):
        for pkg in real_config.build.rootfs.runtime_apt_packages:
            assert pkg in rendered_arm64, f"apt package '{pkg}' missing"

    def test_guest_binaries(self, rendered_arm64):
        for binary in GUEST_BINARIES:
            assert f"COPY {binary} " in rendered_arm64
            assert f"chmod 555 /usr/local/bin/{binary}" in rendered_arm64
        assert "COPY capsem-bench-rs /usr/local/bin/capsem-bench-rs" in rendered_arm64

    def test_ca_cert(self, rendered_arm64):
        assert "capsem-ca.crt" in rendered_arm64
        assert "update-ca-certificates" in rendered_arm64

    def test_system_trust_store_is_the_only_trust_store(self, rendered_arm64):
        assert "import certifi" not in rendered_arm64
        assert "CERTIFI_BUNDLE" not in rendered_arm64

    def test_shell_config(self, rendered_arm64):
        assert "capsem-bashrc" in rendered_arm64
        assert "banner.txt" in rendered_arm64
        assert "tips.txt" in rendered_arm64

    def test_diagnostics(self, rendered_arm64):
        assert "diagnostics/" in rendered_arm64
        assert "capsem-doctor" in rendered_arm64
        assert "capsem-bench" in rendered_arm64
        assert "capsem_bench/" in rendered_arm64
        # The in-VM snapshot CLI was retired with workspace snapshots (#228).
        assert "/usr/local/bin/snapshots" not in rendered_arm64

    def test_rootfs_includes_all_artifacts(self, rendered_arm64):
        """Every ROOTFS_SCRIPTS entry must appear as a COPY line."""
        for artifact in ROOTFS_SCRIPTS:
            assert f"COPY {artifact}" in rendered_arm64, (
                f"{artifact} missing from rootfs Dockerfile"
            )

    def test_pep668_removal(self, rendered_arm64):
        assert "EXTERNALLY-MANAGED" in rendered_arm64

    def test_setuid_strip(self, rendered_arm64):
        assert "-4000" in rendered_arm64

    def test_root_cleanup(self, rendered_arm64):
        assert "rm -rf /root" in rendered_arm64

    def test_apt_https_switch(self, real_config, rendered_arm64):
        snapshot = real_config.build.asset_tools
        assert snapshot.debian_snapshot_base.startswith("https://")
        assert snapshot.debian_security_snapshot_base.startswith("https://")
        assert snapshot.debian_snapshot_base in rendered_arm64
        assert snapshot.debian_security_snapshot_base in rendered_arm64

    def test_x86_64_has_same_packages(self, real_config, rendered_x86):
        """x86_64 gets the same packages as arm64 (arch-agnostic)."""
        for pkg in real_config.build.rootfs.runtime_apt_packages:
            assert pkg in rendered_x86


# ---------------------------------------------------------------------------
# Rootfs: conformance with current Dockerfile.rootfs
# ---------------------------------------------------------------------------


class TestRootfsLayerOrdering:
    """Dockerfile layers must be in the correct order for the build to succeed.

    Many CI failures trace back to ordering bugs: a binary referenced before
    it's COPYed, PATH set before the install, CA cert patched before it exists.
    These tests encode the required ordering as position checks on the rendered
    Dockerfile so we catch them in unit tests, not 20 min into a CI run.
    """

    def _pos(self, text, needle, label=None):
        """Return position of needle in text, with a clear assertion on miss."""
        pos = text.find(needle)
        assert pos != -1, f"Expected to find {label or repr(needle)} in Dockerfile"
        return pos

    def test_guest_binaries_before_root_cleanup(self, rendered_arm64):
        """Guest binaries are COPYed into /usr/local/bin -- must happen before
        /root cleanup which wipes the build context landing area."""
        binary_pos = self._pos(rendered_arm64, "COPY capsem-pty-agent", "guest binary")
        cleanup_pos = rendered_arm64.rfind("rm -rf /root")
        assert binary_pos < cleanup_pos, "Guest binaries must be COPYed before /root cleanup"

    def test_dependency_helper_drops_reacquirable_package_indexes_and_temp_files(
        self, rendered_arm64
    ):
        cleanup = "rm -rf /var/lib/apt/lists/* /var/cache/apt/* /tmp/*"
        assert cleanup in rendered_arm64

    def test_snapshot_sources_replace_inherited_sources_before_apt(self, real_config):
        """Every apt resolution must consume the checked-in HTTPS snapshot."""
        rendered_arm64 = render_dockerfile(
            "Dockerfile.rootfs-dependencies.j2", real_config, "arm64"
        )
        sources = self._pos(
            rendered_arm64,
            real_config.build.asset_tools.debian_snapshot_base,
            "Debian snapshot",
        )
        update = self._pos(rendered_arm64, "apt-get -o", "apt update")
        assert sources < update

    def test_setuid_strip_after_all_installs(self, rendered_arm64):
        """Setuid strip must come after all package installs so no new
        setuid binaries sneak in after the strip."""
        strip_pos = self._pos(rendered_arm64, "-4000", "setuid strip")
        apt_pos = self._pos(rendered_arm64, "apt-get install", "apt install")
        binary_pos = self._pos(rendered_arm64, "COPY capsem-pty-agent", "guest binary")
        assert strip_pos > apt_pos, "setuid strip must come after the apt install"
        assert strip_pos > binary_pos, "setuid strip must come after guest binaries"

    def test_x86_64_has_same_ordering(self, rendered_arm64, rendered_x86):
        """Both architectures must have the same layer ordering."""
        key_markers = [
            "apt-get",
            "capsem-ca.crt",
            "capsem-pty-agent",
            "capsem-bashrc",
            "EXTERNALLY-MANAGED",
            "-4000",
            "rm -rf /root",
            "snapshot.debian.org",
        ]
        arm64_order = [m for m in key_markers if m in rendered_arm64]
        x86_order = [m for m in key_markers if m in rendered_x86]
        assert arm64_order == x86_order, (
            f"Layer ordering differs between arm64 and x86_64:\n"
            f"  arm64:  {arm64_order}\n"
            f"  x86_64: {x86_order}"
        )


class TestRootfsSecurityInvariants:
    """Security-critical properties of the rootfs Dockerfile."""

    def test_guest_binaries_chmod_555(self, rendered_arm64):
        """All guest binaries must be read-only (chmod 555)."""
        for binary in GUEST_BINARIES:
            assert f"chmod 555 /usr/local/bin/{binary}" in rendered_arm64, (
                f"Guest binary {binary} must be chmod 555 (read-only)"
            )

    def test_no_writable_guest_binaries(self, rendered_arm64):
        """Guest binaries must never be chmod 755 or higher."""
        for binary in GUEST_BINARIES:
            assert f"chmod 755 /usr/local/bin/{binary}" not in rendered_arm64, (
                f"Guest binary {binary} must not be writable (755) -- use 555"
            )

    def test_pep668_removed(self, rendered_arm64):
        """PEP 668 marker must be removed so pip works in the ephemeral VM."""
        assert "rm -f /usr/lib/python*/EXTERNALLY-MANAGED" in rendered_arm64

    def test_setuid_bits_stripped(self, rendered_arm64):
        """All setuid/setgid bits must be stripped -- VM runs as root."""
        assert "perm -4000" in rendered_arm64
        assert "perm -2000" in rendered_arm64
        assert "chmod u-s,g-s" in rendered_arm64
        assert 'remaining="$(find / -xdev' in rendered_arm64
        assert 'test -z "$remaining"' in rendered_arm64
        hardening = rendered_arm64[rendered_arm64.index("RUN set -eu;") :]
        assert "|| true" not in hardening
        assert "/dev/null" not in hardening

    def test_apt_sources_https(self, real_config, rendered_arm64):
        """Runtime apt must use HTTPS -- VM blocks port 80."""
        snapshot = real_config.build.asset_tools
        assert snapshot.debian_snapshot_base.startswith("https://")
        assert snapshot.debian_security_snapshot_base.startswith("https://")
        assert snapshot.debian_snapshot_base in rendered_arm64
        assert snapshot.debian_security_snapshot_base in rendered_arm64

    def test_rootfs_strips_iptables_legacy_frontend(self, rendered_arm64):
        """The guest uses iptables-nft only; strip Debian's legacy frontend."""
        assert "rm -f /usr/sbin/iptables-legacy" in rendered_arm64
        assert "/usr/sbin/ip6tables-legacy" in rendered_arm64


_NETWORK_ACQUISITION = re.compile(
    r"\b(?:apt-get|apk|dnf|yum|brew)\s+(?:update|upgrade|install)|"
    r"\b(?:curl|wget)\b[^\n]*(?:https?://)|"
    r"\b(?:uv\s+(?:sync|pip\s+install)|pip\d*\s+install|npm\s+(?:install|update)|"
    r"npx\s|pnpm\s+(?:fetch|install)|cargo\s+(?:fetch|install|update)|"
    r"rustup\s+(?:toolchain\s+install|target\s+add|component\s+add))"
)


@pytest.mark.parametrize("template", ["rootfs", "kernel"])
def test_publishable_asset_source_dockerfiles_are_network_sealed(real_config, template):
    rendered = render_dockerfile(f"Dockerfile.{template}.j2", real_config, "arm64")

    assert rendered.splitlines()[0] == "# check=skip=InvalidDefaultArgInFrom"
    assert "ARG BASE" in rendered
    assert "ARG BASE=" not in rendered
    assert "FROM ${BASE}" in rendered
    assert _NETWORK_ACQUISITION.search(rendered) is None


@pytest.mark.parametrize("template", ["rootfs", "kernel"])
def test_asset_dependency_materializers_own_network_acquisition(real_config, template):
    rendered = render_dockerfile(
        f"Dockerfile.{template}-dependencies.j2",
        real_config,
        "arm64",
    )

    assert _NETWORK_ACQUISITION.search(rendered) is not None
    assert "ARG INPUT_IDENTITY" in rendered
    assert "org.capsem.asset-dependencies.input-key" in rendered


@pytest.mark.parametrize("template", ["rootfs", "kernel"])
def test_asset_dependency_materializers_replace_mutable_apt_sources(
    real_config,
    template,
):
    rendered = render_dockerfile(
        f"Dockerfile.{template}-dependencies.j2",
        real_config,
        "arm64",
    )
    snapshot = real_config.build.asset_tools

    assert snapshot.debian_snapshot_base in rendered
    assert snapshot.debian_security_snapshot_base in rendered
    assert snapshot.debian_snapshot_id in rendered
    assert rendered.index("rm -f /etc/apt/sources.list.d/*") < rendered.index("apt-get -o")


def test_rootfs_dependency_materializer_restores_https_runtime_apt_authority(real_config):
    rendered = render_dockerfile(
        "Dockerfile.rootfs-dependencies.j2",
        real_config,
        "arm64",
    )

    preserve = rendered.index(
        "cp /etc/apt/sources.list.d/debian.sources /tmp/runtime-debian.sources"
    )
    snapshot = rendered.index("rm -f /etc/apt/sources.list.d/*")
    update = rendered.index("apt-get -o")
    restore = rendered.index(
        "install -m 644 /tmp/runtime-debian.sources /etc/apt/sources.list.d/debian.sources"
    )
    assert preserve < snapshot < update < restore
    assert "sed -i 's|URIs: http://|URIs: https://|g' /tmp/runtime-debian.sources" in rendered
    assert "grep -F 'URIs: https://deb.debian.org'" in rendered


@pytest.mark.parametrize("template", ["rootfs", "kernel"])
def test_asset_dependency_materializers_bootstrap_https_trust_before_apt(
    real_config,
    template,
):
    rendered = render_dockerfile(
        f"Dockerfile.{template}-dependencies.j2",
        real_config,
        "arm64",
    )

    trust_stage = rendered.index("FROM ${TRUSTSTORE_IMAGE} AS truststore")
    trust_copy = rendered.index(
        "COPY --from=truststore /etc/ssl/certs/ca-certificates.crt "
        "/etc/ssl/certs/ca-certificates.crt"
    )
    update = rendered.index("apt-get -o")
    assert trust_stage < trust_copy < update


def test_asset_dependency_identity_changes_with_every_executable_input(real_config):
    original = asset_dependency_tag(real_config, "arm64", "rootfs")
    rootfs = real_config.build.rootfs.model_copy(
        update={"runtime_apt_packages": (*real_config.build.rootfs.runtime_apt_packages, "jq")}
    )
    more_packages = real_config.model_copy(
        update={"build": real_config.build.model_copy(update={"rootfs": rootfs})}
    )
    assert asset_dependency_tag(more_packages, "arm64", "rootfs") != original

    assert assetdependencies.image_tag(
        real_config, "arm64", "kernel", b"first rendered materializer"
    ) != assetdependencies.image_tag(
        real_config, "arm64", "kernel", b"second rendered materializer"
    )

    arch = real_config.build.architectures["arm64"]
    changed_arch = arch.model_copy(
        update={"rust_builder_base_image": "registry.example/rust@sha256:" + "f" * 64}
    )
    changed_build = real_config.build.model_copy(
        update={"architectures": {**real_config.build.architectures, "arm64": changed_arch}}
    )
    changed_config = real_config.model_copy(update={"build": changed_build})
    assert assetdependencies.image_tag(
        real_config, "arm64", "kernel", b"same rendered materializer"
    ) != assetdependencies.image_tag(
        changed_config, "arm64", "kernel", b"same rendered materializer"
    )


def test_asset_dependency_require_returns_only_exact_matching_platform_image(
    real_config, monkeypatch: pytest.MonkeyPatch
):
    tag = asset_dependency_tag(real_config, "arm64", "kernel")
    exact = "sha256:" + "d" * 64
    seen: list[list[str]] = []

    def inspect(argv, **_kwargs):
        seen.append(argv)
        return subprocess.CompletedProcess(
            argv, 0, stdout=f"linux/arm64\t{exact}\t{tag}\n", stderr=""
        )

    monkeypatch.setattr("capsem_builder.image.docker.run_cmd", inspect)

    assert require_asset_dependencies(
        "docker", real_config, "arm64", "kernel"
    ) == assetdependencies.AssetDependencyImage(reference=tag, image_id=exact)
    assert seen[0][-1] == tag


@patch("capsem_builder.image.docker.require_asset_dependencies")
@patch("capsem_builder.image.docker.docker_build")
def test_asset_dependency_materializer_is_the_only_network_open_build(
    docker_build_mock,
    require_mock,
    real_config,
    monkeypatch: pytest.MonkeyPatch,
):
    missing = subprocess.CalledProcessError(1, ["docker", "image", "inspect"])
    monkeypatch.setattr("capsem_builder.image.docker.detect_runtime", lambda: "docker")
    monkeypatch.setattr("capsem_builder.image.docker.run_cmd", MagicMock(side_effect=missing))
    monkeypatch.delenv("GITHUB_ACTIONS", raising=False)
    exact = "sha256:" + "e" * 64
    resolved = assetdependencies.AssetDependencyImage(
        reference=assetdependencies.image_tag(
            real_config,
            "arm64",
            "kernel",
            render_dockerfile("Dockerfile.kernel-dependencies.j2", real_config, "arm64").encode(),
        ),
        image_id=exact,
    )
    require_mock.return_value = resolved

    assert (
        materialize_asset_dependencies(
            real_config,
            "arm64",
            template="kernel",
            repo_root=PROJECT_ROOT,
        )
        == resolved
    )

    tag = assetdependencies.image_tag(
        real_config,
        "arm64",
        "kernel",
        render_dockerfile("Dockerfile.kernel-dependencies.j2", real_config, "arm64").encode(),
    )
    assert docker_build_mock.call_args.kwargs == {
        "network": BuildNetwork.DEFAULT,
        "build_args": {
            "BASE": real_config.build.architectures["arm64"].base_image,
            "TRUSTSTORE_IMAGE": real_config.build.architectures["arm64"].rust_builder_base_image,
            "INPUT_IDENTITY": tag,
        },
        "ci_cache": False,
    }


@patch("capsem_builder.image.docker.require_asset_dependencies")
@patch("capsem_builder.image.docker.docker_build")
def test_unexportable_cached_dependency_falls_back_to_local_build(
    docker_build_mock, require_mock, real_config, monkeypatch: pytest.MonkeyPatch
):
    tag = asset_dependency_tag(real_config, "arm64", "rootfs")
    resolved = assetdependencies.AssetDependencyImage(reference=tag, image_id="sha256:" + "e" * 64)
    require_mock.return_value = resolved
    seen: list[list[str]] = []

    def command(argv, **_kwargs):
        seen.append(argv)
        if argv[1:3] == ["image", "inspect"]:
            return subprocess.CompletedProcess(argv, 0, stdout="", stderr="")
        if argv[1] == "build":
            return subprocess.CompletedProcess(argv, 1, stdout="", stderr="insufficient_scope")
        raise AssertionError(f"unexpected Docker command: {argv}")

    monkeypatch.setattr("capsem_builder.image.docker.detect_runtime", lambda: "docker")
    monkeypatch.setattr("capsem_builder.image.docker.run_cmd", command)
    monkeypatch.setattr(
        "capsem_builder.image.docker._try_import_asset_dependencies",
        lambda *_args, **_kwargs: False,
    )
    removed = MagicMock()
    monkeypatch.setattr("capsem_builder.image.docker.remove_image", removed)

    assert (
        materialize_asset_dependencies(
            real_config, "arm64", template="rootfs", repo_root=PROJECT_ROOT
        )
        == resolved
    )
    assert any(command[1] == "build" for command in seen), "cached layers were never tested"
    removed.assert_called_with("docker", tag)
    docker_build_mock.assert_called_once()


# ---------------------------------------------------------------------------
# Kernel Dockerfile
# ---------------------------------------------------------------------------


class TestRenderKernel:
    """Kernel Dockerfile renders correctly for both architectures."""

    def test_context_uses_checked_in_kernel_source(self, real_config):
        context = generate_build_context("Dockerfile.kernel.j2", real_config, "arm64")
        assert context["kernel_version"] == real_config.build.kernel.version
        assert context["kernel_sha256"] == real_config.build.kernel.sha256

    def test_every_kernel_patch_is_applied_without_fuzz(self, real_config):
        result = render_dockerfile("Dockerfile.kernel.j2", real_config, "arm64")
        assert real_config.build.kernel.patches
        for kernel_patch in real_config.build.kernel.patches:
            name = kernel_patch.removeprefix("kernel/patches/")
            assert (
                f"patch -p1 --forward --fuzz=0 --no-backup-if-mismatch < /tmp/kernel-patches/{name}"
                in result
            )
        # Patched before the config is generated, so every option sees the patched tree.
        assert result.index("patch -p1") < result.index("make KCONFIG_ALLCONFIG=")

    def test_arm64_from(self, real_config):
        result = render_dockerfile("Dockerfile.kernel.j2", real_config, "arm64")
        dependency = render_dockerfile("Dockerfile.kernel-dependencies.j2", real_config, "arm64")
        assert "FROM ${BASE}" in dependency
        assert "FROM ${BASE}" in result
        assert "FROM --platform=" not in result

    def test_arm64_defconfig(self, real_config):
        result = render_dockerfile("Dockerfile.kernel.j2", real_config, "arm64")
        assert "defconfig.arm64" in result

    def test_arm64_kernel_image(self, real_config):
        result = render_dockerfile("Dockerfile.kernel.j2", real_config, "arm64")
        assert "arch/arm64/boot/Image" in result

    def test_x86_64_from(self, real_config):
        result = render_dockerfile("Dockerfile.kernel.j2", real_config, "x86_64")
        dependency = render_dockerfile("Dockerfile.kernel-dependencies.j2", real_config, "x86_64")
        assert "FROM ${BASE}" in dependency
        assert "FROM ${BASE}" in result
        assert "FROM --platform=" not in result

    def test_x86_64_defconfig(self, real_config):
        result = render_dockerfile("Dockerfile.kernel.j2", real_config, "x86_64")
        assert "defconfig.x86_64" in result

    def test_x86_64_kernel_image(self, real_config):
        result = render_dockerfile("Dockerfile.kernel.j2", real_config, "x86_64")
        assert "arch/x86_64/boot/bzImage" in result

    def test_kernel_version_in_url(self, real_config):
        result = render_dockerfile("Dockerfile.kernel-dependencies.j2", real_config, "arm64")
        assert real_config.build.kernel.version in result
        assert "kernel.org" in result

    def test_busybox_and_initrd(self, real_config):
        result = render_dockerfile("Dockerfile.kernel.j2", real_config, "arm64")
        assert "busybox" in result
        assert "initrd" in result.lower()

    def test_capsem_init_copied(self, real_config):
        result = render_dockerfile("Dockerfile.kernel.j2", real_config, "arm64")
        assert "capsem-init" in result


# ---------------------------------------------------------------------------
# Build context generation
# ---------------------------------------------------------------------------


class TestGenerateBuildContext:
    """generate_build_context() produces correct context dicts."""

    def test_rootfs_keys(self, real_config):
        ctx = generate_build_context("Dockerfile.rootfs.j2", real_config, "arm64")
        assert "arch" in ctx
        assert "arch_name" in ctx
        assert "apt_packages" in ctx
        assert "guest_binaries" in ctx
        for retired in ("python_packages", "npm_packages", "npm_prefix"):
            assert retired not in ctx

    def test_kernel_keys(self, real_config):
        ctx = generate_build_context("Dockerfile.kernel.j2", real_config, "arm64")
        assert "arch" in ctx
        assert "arch_name" in ctx
        assert "kernel_version" in ctx
        assert "kernel_sha256" in ctx

    def test_rootfs_has_no_generic_curl_installer_rail(self, real_config):
        ctx = generate_build_context("Dockerfile.rootfs.j2", real_config, "arm64")
        assert "curl_installs" not in ctx

    def test_rootfs_arch_config(self, real_config):
        ctx = generate_build_context("Dockerfile.rootfs.j2", real_config, "arm64")
        assert ctx["arch"].docker_platform == "linux/arm64"
        assert ctx["arch_name"] == "arm64"

    def test_x86_arch_config(self, real_config):
        ctx = generate_build_context("Dockerfile.rootfs.j2", real_config, "x86_64")
        assert ctx["arch"].docker_platform == "linux/amd64"
        assert ctx["arch_name"] == "x86_64"

    def test_invalid_arch_raises(self, real_config):
        with pytest.raises(KeyError):
            generate_build_context("Dockerfile.rootfs.j2", real_config, "riscv64")

    def test_unknown_template_raises(self, real_config):
        with pytest.raises(ValueError, match="Unknown template"):
            generate_build_context("Dockerfile.unknown.j2", real_config, "arm64")


# ---------------------------------------------------------------------------
# Edge cases
# ---------------------------------------------------------------------------


class TestEdgeCases:
    """Edge cases and minimal configs."""

    def test_unknown_template_render_raises(self, real_config):
        with pytest.raises(ValueError, match="Unknown template"):
            render_dockerfile("Dockerfile.bogus.j2", real_config, "arm64")

    def test_render_is_deterministic(self, real_config):
        """Two renders with same input produce identical output."""
        a = render_dockerfile("Dockerfile.rootfs.j2", real_config, "arm64")
        b = render_dockerfile("Dockerfile.rootfs.j2", real_config, "arm64")
        assert a == b


# ---------------------------------------------------------------------------
# Build execution: detect_runtime, is_ci
# ---------------------------------------------------------------------------


class TestDetectRuntime:
    @patch("capsem_builder.image.docker.check_container_runtime")
    def test_docker_found(self, mock_check):
        from capsem_builder.image.doctor import CheckResult

        mock_check.return_value = CheckResult(
            name="container-runtime", passed=True, detail="Docker version 27.1.1"
        )
        assert detect_runtime() == "docker"

    @patch("capsem_builder.image.docker.check_container_runtime")
    def test_not_found_raises(self, mock_check):
        from capsem_builder.image.doctor import CheckResult

        mock_check.return_value = CheckResult(
            name="container-runtime",
            passed=False,
            detail="docker not found",
            fix="brew install colima docker",
        )
        with pytest.raises(RuntimeError, match="container-runtime"):
            detect_runtime()


class TestIsCi:
    @patch.dict("os.environ", {"GITHUB_ACTIONS": "true"})
    def test_ci_true(self):
        assert is_ci() is True

    @patch.dict("os.environ", {}, clear=True)
    def test_ci_false(self):
        assert is_ci() is False


# ---------------------------------------------------------------------------
# Build execution: sync_container_clock
# ---------------------------------------------------------------------------


class TestSyncContainerClock:
    @patch("capsem_builder.image.docker.sys")
    @patch("capsem_builder.image.docker.run_cmd")
    def test_syncs_via_bounded_shared_primitive(self, mock_run, mock_sys):
        mock_sys.platform = "darwin"
        mock_sys.executable = sys.executable
        sync_container_clock()
        cmd = mock_run.call_args[0][0]
        assert cmd[0] == sys.executable
        assert cmd[1].endswith("/build_system/scripts/build/sync-container-clock.py")
        assert mock_run.call_args.kwargs["timeout"] == 15

    @patch("capsem_builder.image.docker.sys")
    @patch("capsem_builder.image.docker.run_cmd")
    def test_noop_on_linux(self, mock_run, mock_sys):
        mock_sys.platform = "linux"
        sync_container_clock()
        mock_run.assert_not_called()

    @patch("capsem_builder.image.docker.sys")
    @patch("capsem_builder.image.docker.run_cmd")
    def test_propagates_errors(self, mock_run, mock_sys):
        mock_sys.platform = "darwin"
        mock_run.side_effect = Exception("VM not running")
        with pytest.raises(Exception, match="VM not running"):
            sync_container_clock()


# ---------------------------------------------------------------------------
# Build execution: docker_build
# ---------------------------------------------------------------------------


class TestDockerBuild:
    @patch("capsem_builder.image.docker.run_cmd")
    def test_builder_boundaries_reject_raw_network_strings(self, mock_run):
        with pytest.raises(TypeError, match="BuildNetwork enum"):
            cast(Any, docker_build)(
                runtime="docker",
                tag="raw-build",
                dockerfile_path="Dockerfile",
                context_dir=".",
                platform="linux/amd64",
                network="none",
            )
        with pytest.raises(TypeError, match="ContainerNetwork enum"):
            cast(Any, create_erofs)(
                "docker",
                Path("rootfs.tar"),
                Path("rootfs.erofs"),
                "lz4hc",
                tool_image="asset-tools",
                runtime_network="none",
            )

        mock_run.assert_not_called()

    @patch("capsem_builder.image.docker.run_cmd")
    def test_regular_build(self, mock_run):
        docker_build(
            runtime="docker",
            tag="test-image",
            dockerfile_path="/tmp/Dockerfile",
            context_dir="/tmp/ctx",
            platform="linux/arm64",
            network=BuildNetwork.DEFAULT,
        )
        cmd = mock_run.call_args[0][0]
        assert cmd[0] == "docker"
        assert "build" in cmd
        assert "--load" in cmd, "a builder with its own store would keep the image"
        assert "--platform" in cmd
        assert "linux/arm64" in cmd
        assert "-t" in cmd
        assert "test-image" in cmd

    @patch("capsem_builder.image.docker.run_cmd")
    def test_ci_docker_uses_buildx(self, mock_run):
        docker_build(
            runtime="docker",
            tag="test-image",
            dockerfile_path="/tmp/Dockerfile",
            context_dir="/tmp/ctx",
            platform="linux/arm64",
            network=BuildNetwork.DEFAULT,
            ci_cache=True,
        )
        cmd = mock_run.call_args[0][0]
        assert cmd[:3] == ["docker", "buildx", "build"]
        assert "--cache-from" in cmd
        assert "--cache-to" in cmd
        assert "--load" in cmd

    @patch("capsem_builder.image.docker.run_cmd")
    def test_build_args(self, mock_run):
        docker_build(
            runtime="docker",
            tag="test",
            dockerfile_path="/tmp/Dockerfile",
            context_dir="/tmp/ctx",
            platform="linux/arm64",
            network=BuildNetwork.NONE,
            build_args={"KERNEL_VERSION": "6.6.131"},
        )
        cmd = mock_run.call_args[0][0]
        assert "--build-arg" in cmd
        idx = cmd.index("--build-arg")
        assert cmd[idx + 1] == "KERNEL_VERSION=6.6.131"


# ---------------------------------------------------------------------------
# Build execution: extract/export
# ---------------------------------------------------------------------------


class TestExtractKernelAssets:
    @patch("capsem_builder.image.docker.run_cmd")
    def test_create_cp_rm_sequence(self, mock_run):
        mock_run.return_value = MagicMock(stdout="container123\n")
        out = Path("/tmp/test-assets")
        extract_kernel_assets("docker", "kernel-img", "linux/arm64", out)
        calls = mock_run.call_args_list
        # create, cp vmlinuz, cp initrd, rm
        assert len(calls) == 4
        assert "create" in calls[0][0][0]
        assert "cp" in calls[1][0][0]
        assert "cp" in calls[2][0][0]
        assert "rm" in calls[3][0][0]


class TestExportContainerFs:
    @patch("capsem_builder.image.docker.run_cmd")
    def test_create_export_rm_sequence(self, mock_run):
        mock_run.return_value = MagicMock(stdout="container456\n")
        export_container_fs("docker", "rootfs-img", "linux/arm64", Path("/tmp/rootfs.tar"))
        calls = mock_run.call_args_list
        assert len(calls) == 3
        assert "create" in calls[0][0][0]
        assert "export" in calls[1][0][0]
        assert "rm" in calls[2][0][0]


# ---------------------------------------------------------------------------
# Build execution: rootfs assets
# ---------------------------------------------------------------------------


# ---------------------------------------------------------------------------
# Clock-skew resilience: apt-get must bypass both date checks
# ---------------------------------------------------------------------------


class TestAptClockSkewOptions:
    """Every apt-get update must include both Check-Valid-Until=false and
    Check-Date=false so builds survive Colima VM clock drift.

    Regression test for: container VM clock behind real time causes
    "Release file is not valid yet" errors even with Check-Valid-Until=false.
    """

    APT_CLOCK_SKEW_OPTIONS: ClassVar[list[str]] = [
        "Acquire::Check-Valid-Until=false",
        "Acquire::Check-Date=false",
    ]

    def test_rootfs_template_has_both_options(self, rendered_arm64):
        for opt in self.APT_CLOCK_SKEW_OPTIONS:
            assert opt in rendered_arm64, (
                f"Dockerfile.rootfs.j2 missing apt option '{opt}' -- "
                "builds will fail when container clock drifts"
            )

    def test_kernel_template_has_both_options(self, real_config):
        rendered = render_dockerfile("Dockerfile.kernel-dependencies.j2", real_config, "arm64")
        for opt in self.APT_CLOCK_SKEW_OPTIONS:
            assert opt in rendered, (
                f"Dockerfile.kernel.j2 missing apt option '{opt}' -- "
                "builds will fail when container clock drifts"
            )

    @patch("capsem_builder.image.docker.run_cmd")
    def test_create_erofs_is_post_materialization_and_cannot_run_apt(self, mock_run):
        create_erofs(
            "docker",
            Path("/tmp/rootfs.tar"),
            Path("/tmp/rootfs.erofs"),
            "lz4hc",
            "65536",
            "12",
            tool_image=EXACT_EROFS_BASE,
            runtime_network=ContainerNetwork.NONE,
        )
        cmd_str = " ".join(mock_run.call_args[0][0])
        assert "apt" not in cmd_str
        assert "--network none" in cmd_str
        assert "--pull never" in cmd_str


class TestCreateErofs:
    @staticmethod
    def _rootfs_limits(**updates: Any) -> RootfsConfig:
        values = {
            "max_uncompressed_bytes": 1_024,
            "max_erofs_bytes": 512,
            "runtime_apt_packages": ("runc",),
            **updates,
        }
        return RootfsConfig(**values)

    def test_rootfs_export_rejects_uncompressed_growth(self, tmp_path: Path):
        archive = tmp_path / "rootfs.tar"
        archive.write_bytes(b"x" * 1_025)

        with pytest.raises(ValueError, match=r"uncompressed rootfs.*1025.*1024"):
            validate_rootfs_export(archive, self._rootfs_limits())

    def test_rootfs_export_rejects_unsafe_member_before_container_extract(self, tmp_path: Path):
        payload = tmp_path / "payload"
        payload.write_bytes(b"payload")
        archive = tmp_path / "rootfs.tar"
        with tarfile.open(archive, "w") as output:
            output.add(payload, arcname="../escaped")

        with pytest.raises(ValueError, match="unsafe rootfs archive member"):
            validate_rootfs_export(
                archive,
                self._rootfs_limits(max_uncompressed_bytes=10_240),
            )

    def test_erofs_rejects_compressed_growth(self, tmp_path: Path):
        image = tmp_path / "rootfs.erofs"
        image.write_bytes(b"x" * 513)

        with pytest.raises(ValueError, match=r"EROFS rootfs.*513.*512"):
            validate_erofs_size(image, self._rootfs_limits())

    @pytest.mark.parametrize(
        ("host_machine", "expected_platform"),
        [
            ("x86_64", "linux/amd64"),
            ("AMD64", "linux/amd64"),
            ("arm64", "linux/arm64"),
            ("aarch64", "linux/arm64"),
        ],
    )
    @patch("capsem_builder.image.docker.run_cmd")
    def test_helper_container_uses_host_native_platform_and_bounded_output(
        self,
        mock_run,
        host_machine,
        expected_platform,
        monkeypatch,
    ):
        monkeypatch.setattr("capsem_builder.image.docker.platform.machine", lambda: host_machine)

        create_erofs(
            "docker",
            Path("/tmp/rootfs.tar"),
            Path("/tmp/rootfs.erofs"),
            "lz4hc",
            "65536",
            "12",
            tool_image=EXACT_EROFS_BASE,
            runtime_network=ContainerNetwork.NONE,
        )

        command = mock_run.call_args.args[0]
        assert command[command.index("--platform") + 1] == expected_platform
        assert mock_run.call_args.kwargs["capture"] is True

    @patch("capsem_builder.image.docker.run_cmd")
    def test_helper_container_rejects_unknown_host_architecture(self, mock_run, monkeypatch):
        monkeypatch.setattr("capsem_builder.image.docker.platform.machine", lambda: "riscv64")

        with pytest.raises(RuntimeError, match="unsupported Docker host architecture: riscv64"):
            create_erofs(
                "docker",
                Path("/tmp/rootfs.tar"),
                Path("/tmp/rootfs.erofs"),
                "lz4hc",
                "65536",
                "12",
                tool_image=EXACT_EROFS_BASE,
                runtime_network=ContainerNetwork.NONE,
            )

        mock_run.assert_not_called()

    @patch("capsem_builder.image.docker.run_cmd")
    def test_zstd_is_not_an_erofs_release_format(self, mock_run):
        with pytest.raises(ValueError, match="unsupported EROFS compression"):
            create_erofs(
                "docker",
                Path("/tmp/rootfs.tar"),
                Path("/tmp/rootfs.erofs"),
                "zstd",
                "65536",
                tool_image=EXACT_EROFS_BASE,
                runtime_network=ContainerNetwork.NONE,
            )

        mock_run.assert_not_called()

    @patch("capsem_builder.image.docker.run_cmd")
    def test_lz4hc_uses_release_erofs_utils_image(self, mock_run):
        create_erofs(
            "docker",
            Path("/tmp/rootfs.tar"),
            Path("/tmp/rootfs.erofs"),
            "lz4hc",
            "65536",
            "12",
            tool_image=EXACT_EROFS_BASE,
            runtime_network=ContainerNetwork.NONE,
        )
        cmd = mock_run.call_args[0][0]
        cmd_str = " ".join(cmd)
        assert EXACT_EROFS_BASE in cmd
        assert "-Enosbcrc" in cmd_str
        assert "-zlz4hc,level=12" in cmd_str
        assert "-C65536" in cmd_str

    @patch("capsem_builder.image.docker.run_cmd")
    def test_preserves_output_subdirectory(self, mock_run):
        create_erofs(
            "docker",
            Path("/tmp/rootfs.tar"),
            Path("/tmp/out/rootfs.erofs"),
            "lz4hc",
            "65536",
            "12",
            tool_image=EXACT_EROFS_BASE,
            runtime_network=ContainerNetwork.NONE,
        )
        cmd = mock_run.call_args[0][0]
        cmd_str = " ".join(cmd)
        volume_arg = cmd[cmd.index("-v") + 1]
        host_dir, container_dir = volume_arg.split(":", 1)
        assert Path(host_dir).resolve() == Path("/tmp").resolve()
        assert container_dir == "/assets"
        assert "mkdir -p /assets/out" in cmd_str
        assert "tar xf /assets/rootfs.tar -C /rootfs" in cmd_str
        assert " /assets/out/rootfs.erofs /rootfs" in cmd_str

    @patch("capsem_builder.image.docker.run_cmd")
    def test_id_offset_shifts_owners_into_the_workload_namespace(self, mock_run):
        create_erofs(
            "docker",
            Path("/tmp/rootfs.tar"),
            Path("/tmp/rootfs.erofs"),
            "lz4hc",
            "65536",
            "12",
            tool_image=EXACT_EROFS_BASE,
            runtime_network=ContainerNetwork.NONE,
            id_offset=100000,
        )
        cmd_str = " ".join(mock_run.call_args[0][0])
        assert "--uid-offset=100000 --gid-offset=100000 /assets/rootfs.erofs" in cmd_str

    @patch("capsem_builder.image.docker.run_cmd")
    def test_without_an_id_offset_owners_are_kept(self, mock_run):
        create_erofs(
            "docker",
            Path("/tmp/rootfs.tar"),
            Path("/tmp/rootfs.erofs"),
            "lz4hc",
            tool_image=EXACT_EROFS_BASE,
            runtime_network=ContainerNetwork.NONE,
        )
        assert "-offset" not in " ".join(mock_run.call_args[0][0])

    @patch("capsem_builder.image.docker.run_cmd")
    def test_a_non_positive_id_offset_is_refused(self, mock_run):
        with pytest.raises(ValueError, match="id offset"):
            create_erofs(
                "docker",
                Path("/tmp/rootfs.tar"),
                Path("/tmp/rootfs.erofs"),
                "lz4hc",
                tool_image=EXACT_EROFS_BASE,
                runtime_network=ContainerNetwork.NONE,
                id_offset=0,
            )
        mock_run.assert_not_called()

    @patch("capsem_builder.image.docker.run_cmd")
    def test_chowns_output_to_invoking_user(self, mock_run):
        create_erofs(
            "docker",
            Path("/tmp/rootfs.tar"),
            Path("/tmp/out/rootfs.erofs"),
            "lz4hc",
            None,
            "12",
            tool_image=EXACT_EROFS_BASE,
            runtime_network=ContainerNetwork.NONE,
        )

        cmd_str = " ".join(mock_run.call_args[0][0])

        assert f"chown {os.getuid()}:{os.getgid()} /assets/out/rootfs.erofs" in cmd_str


class TestBuildLedger:
    def test_file_ledger_entry_uses_blake3_and_relative_path(self, tmp_path):
        data = tmp_path / "context" / "nested" / "file.txt"
        data.parent.mkdir(parents=True)
        data.write_text("ledger")

        entry = _file_ledger_entry(data, base=tmp_path / "context")

        assert entry["path"] == "nested/file.txt"
        assert entry["size"] == len("ledger")
        assert len(entry["blake3"]) == 64

    def test_directory_tree_hash_changes_with_file_contents(self, tmp_path):
        context = tmp_path / "ctx"
        context.mkdir()
        (context / "Dockerfile").write_text("FROM scratch\n")
        first = _directory_tree_hash(context)

        (context / "Dockerfile").write_text("FROM busybox\n")
        second = _directory_tree_hash(context)

        assert first != second

    def test_append_build_ledger_writes_jsonl_records(self, tmp_path):
        arch_output = tmp_path / "assets" / "arm64"
        ledger = _append_build_ledger(
            arch_output,
            {
                "stage": "rootfs.erofs",
                "outputs": [{"path": "rootfs.erofs", "size": 4, "blake3": "0" * 64}],
            },
        )

        records = [json.loads(line) for line in ledger.read_text().splitlines()]
        assert ledger.name == BUILD_LEDGER_NAME
        assert records[0]["schema"] == "capsem.build_ledger.v1"
        assert records[0]["stage"] == "rootfs.erofs"
        assert records[0]["outputs"][0]["path"] == "rootfs.erofs"

    def test_rootfs_config_input_record_tracks_declared_inputs_not_installed_state(
        self, real_config
    ):
        record = _rootfs_config_input_record(real_config, "arm64")

        assert record["stage"] == "rootfs.config_inputs"
        assert record["arch"] == "arm64"
        assert record["rendered_rootfs_inputs"] == {
            "apt_packages": list(real_config.build.rootfs.runtime_apt_packages),
        }
        assert "package_inputs" not in record
        assert record["erofs"] == {
            "enabled": True,
            "compression": "lz4hc",
            "compression_level": 12,
            "cluster_size": real_config.build.erofs.cluster_size,
        }
        assert "installed_packages" not in record
        assert "installed_versions" not in record

    @patch("capsem_builder.image.docker.run_cmd")
    def test_generate_cyclonedx_obom_extracts_rootfs_and_runs_cdxgen(self, mock_run, tmp_path):
        repo_root = tmp_path
        (repo_root / "cache" / "target" / "tmp").mkdir(parents=True)
        rootfs_tar = tmp_path / "rootfs.tar"
        rootfs_tar.write_bytes(b"tar")
        output = tmp_path / "assets" / "arm64" / "obom.cdx.json"

        def fake_run(cmd, **_kwargs):
            if "cdxgen" in cmd:
                extracted_rootfs = "/rootfs"
                output.write_text(
                    json.dumps(
                        {
                            "bomFormat": "CycloneDX",
                            "metadata": {
                                "timestamp": "2030-01-02T03:04:05Z",
                                "component": {
                                    "type": "container",
                                    "name": "rootfs",
                                    "version": "latest",
                                    "purl": "pkg:container/rootfs@latest",
                                },
                                "tools": {"components": [{"name": "cdxgen", "version": "11.0.0"}]},
                            },
                            "components": [
                                {
                                    "type": "library",
                                    "name": "sendmail-bin",
                                    "purl": "pkg:deb/debian/sendmail-bin@1.0?distro=debian-12",
                                    "licenses": [{"license": {"id": "sendmail"}}],
                                    "properties": [
                                        {
                                            "name": "source",
                                            "value": f"{extracted_rootfs}/usr/bin/sendmail",
                                        }
                                    ],
                                },
                                {
                                    "type": "library",
                                    "name": "fonts-bitstream-vera",
                                    "purl": "pkg:deb/debian/fonts-bitstream-vera@1.10",
                                    "licenses": [{"license": {"id": "bitstream-vera"}}],
                                },
                            ],
                        }
                    )
                )
            return MagicMock(stdout="")

        mock_run.side_effect = fake_run

        result = generate_cyclonedx_obom(
            rootfs_tar,
            output,
            repo_root=repo_root,
            architecture="arm64",
            runtime="docker",
            tool_image=EXACT_EROFS_BASE,
            tool_platform="linux/amd64",
            runtime_network=ContainerNetwork.NONE,
        )

        assert result == output
        # The rootfs is never unpacked on the host (#241). A macOS checkout is
        # case-insensitive and folds libxt_TOS.so and libxt_tos.so into one
        # file, an unprivileged extraction drops every setuid bit, and the scan
        # then crawled the unpacked tree across the VM share: a wrong OBOM ten
        # times slower. Only the tar crosses the mount, read-only, and root
        # unpacks it on the container's own Linux filesystem.
        assert len(mock_run.call_args_list) == 2
        cdxgen_cmd = mock_run.call_args_list[0][0][0]
        assert cdxgen_cmd[:7] == [
            "docker",
            "run",
            "--rm",
            "--pull",
            "never",
            "--network",
            "none",
        ]
        assert f"{rootfs_tar.parent.resolve()}:/input:ro" in cdxgen_cmd
        assert not any(arg.endswith(":/rootfs:ro") for arg in cdxgen_cmd)
        image_at = cdxgen_cmd.index(EXACT_EROFS_BASE)
        assert cdxgen_cmd[image_at + 1 : image_at + 4] == ["sh", "-eu", "-c"]
        assert 'chown "$uid:$gid" "$output"' in cdxgen_cmd[image_at + 4]
        assert cdxgen_cmd[image_at + 6 : image_at + 9] == [
            f"/output/{output.name}",
            str(os.getuid()),
            str(os.getgid()),
        ]
        extract_at = cdxgen_cmd.index("capsem-rootfs-extract")
        extract_script = cdxgen_cmd[extract_at - 1]
        for excluded in ("dev/*", "proc/*", "sys/*"):
            assert f"--exclude='{excluded}'" in extract_script
        assert '-xf "$1" -C /rootfs' in extract_script
        assert cdxgen_cmd[extract_at + 1] == f"/input/{rootfs_tar.name}"
        cdxgen_at = cdxgen_cmd.index("cdxgen")
        assert cdxgen_at == extract_at + 2
        assert cdxgen_cmd[cdxgen_at + 1 :] == [
            "/rootfs",
            "-t",
            "rootfs",
            "--no-validate",
            "-o",
            f"/output/{output.name}",
        ]
        assert mock_run.call_args_list[0].kwargs["capture"] is True
        validate_cmd = mock_run.call_args_list[1][0][0]
        validate_at = validate_cmd.index("cdx-validate")
        assert validate_cmd[:7] == cdxgen_cmd[:7]
        assert validate_cmd[validate_at:] == [
            "cdx-validate",
            "--strict",
            "--no-deep",
            "--fail-severity",
            "critical",
            "--no-include-manual",
            "-i",
            f"/output/{output.name}",
        ]
        assert mock_run.call_args_list[1].kwargs["capture"] is True

        document = json.loads(output.read_text())
        assert "timestamp" not in document["metadata"]
        assert "serialNumber" not in document
        assert document["metadata"]["component"] == {
            "type": "operating-system",
            "name": "capsem-rootfs-arm64",
            "version": "guest-rootfs",
            "properties": [
                {"name": "capsem:evidence:scope", "value": "exported-rootfs"},
                {"name": "capsem:guest:architecture", "value": "arm64"},
            ],
        }
        components = {component["name"]: component for component in document["components"]}
        assert components["sendmail-bin"]["licenses"][0]["license"]["id"] == "Sendmail"
        assert (
            components["fonts-bitstream-vera"]["licenses"][0]["license"]["id"] == "Bitstream-Vera"
        )
        assert components["sendmail-bin"]["properties"][0]["value"] == "/usr/bin/sendmail"

    def test_validate_cyclonedx_obom_rejects_live_host_inventory(self, tmp_path):
        output = tmp_path / "obom.cdx.json"
        output.write_text(
            json.dumps(
                {
                    "bomFormat": "CycloneDX",
                    "metadata": {
                        "component": {
                            "type": "operating-system",
                            "name": "capsem-rootfs-arm64",
                            "properties": [
                                {"name": "capsem:evidence:scope", "value": "exported-rootfs"}
                            ],
                        },
                        "tools": {"components": [{"name": "cdxgen", "version": "12.7.0"}]},
                    },
                    "components": [
                        {
                            "type": "library",
                            "name": "apt",
                            "purl": "pkg:deb/debian/apt@2.6.1?distro=debian-12",
                        },
                        {
                            "type": "application",
                            "name": "Chrome extension",
                            "properties": [
                                {"name": "cdx:osquery:category", "value": "chrome_extensions"}
                            ],
                        },
                    ],
                }
            )
        )

        with pytest.raises(RuntimeError, match="live-host inventory"):
            _validate_cyclonedx_obom(output)

    def test_rootfs_component_identity_covers_how_outputs_are_made(self):
        """A cached rootfs component carries its OBOM and EROFS, so the key
        must move when the tools or the recipe that produce them move --
        otherwise a fixed OBOM (#241) never replaces a cached broken one."""
        build_inputs = {
            "arch": "arm64",
            "template": "rootfs",
            "docker_platform": "linux/arm64",
            "dockerfile": {"hash": "d"},
            "build_context": {"hash": "c"},
            "dependency_image": {"reference": "deps", "image_id": "sha256:1"},
        }
        rootfs_config = {"stage": "rootfs.config_inputs", "arch": "arm64"}
        base = _rootfs_component_identity(build_inputs, rootfs_config, "tools:a")
        assert base == _rootfs_component_identity(build_inputs, rootfs_config, "tools:a")
        assert base != _rootfs_component_identity(build_inputs, rootfs_config, "tools:b")
        with patch("capsem_builder.image.docker.ROOTFS_OUTPUT_RECIPE", "next-recipe"):
            assert base != _rootfs_component_identity(build_inputs, rootfs_config, "tools:a")

    def test_normalize_cyclonedx_obom_removes_nondeterministic_host_context(self, tmp_path):
        output = tmp_path / "obom.cdx.json"
        output.write_text(
            json.dumps(
                {
                    "bomFormat": "CycloneDX",
                    "serialNumber": "urn:uuid:random",
                    "metadata": {
                        "timestamp": "2030-01-02T03:04:05Z",
                        "component": {"type": "container", "name": "random-rootfs"},
                        "tools": {
                            "components": [
                                {
                                    "name": "trivy",
                                    "version": "1",
                                    "hashes": [{"alg": "SHA-256", "content": "host-binary"}],
                                    "properties": [
                                        {
                                            "name": "internal:binary_path",
                                            "value": "trivy-darwin-arm64",
                                        },
                                        {"name": "stable", "value": "kept"},
                                    ],
                                }
                            ]
                        },
                    },
                    "annotations": [{"text": "generated today for random-rootfs"}],
                    "components": [
                        {
                            "name": "file",
                            "bom-ref": "pkg:generic/file",
                            "properties": [{"name": "path", "value": "/rootfs/etc/os-release"}],
                        },
                        {
                            "type": "cryptographic-asset",
                            "name": "nondeterministic certificate",
                            "bom-ref": "crypto/certificate/collision",
                        },
                    ],
                    "dependencies": [
                        {
                            "ref": "pkg:generic/file",
                            "dependsOn": ["crypto/certificate/collision"],
                        },
                        {"ref": "crypto/certificate/collision", "dependsOn": []},
                    ],
                }
            )
        )

        _normalize_cyclonedx_obom(output, architecture="x86_64")

        document = json.loads(output.read_text())
        assert "serialNumber" not in document
        assert "timestamp" not in document["metadata"]
        assert "annotations" not in document
        tool = document["metadata"]["tools"]["components"][0]
        assert "hashes" not in tool
        assert tool["properties"] == [{"name": "stable", "value": "kept"}]
        assert document["components"][0]["properties"][0]["value"] == "/etc/os-release"
        assert all(item.get("type") != "cryptographic-asset" for item in document["components"])
        assert document["dependencies"] == [{"dependsOn": [], "ref": "pkg:generic/file"}]

    def test_normalize_cyclonedx_obom_is_byte_deterministic_for_set_arrays(self, tmp_path):
        first = tmp_path / "first.json"
        second = tmp_path / "second.json"
        components = [
            {"type": "library", "name": "zlib", "version": "1"},
            {"type": "library", "name": "apt", "version": "2"},
        ]

        def document(items):
            return {
                "bomFormat": "CycloneDX",
                "metadata": {"tools": {"components": [{"name": "cdxgen", "version": "12.7.0"}]}},
                "components": items,
            }

        first.write_text(json.dumps(document(components)))
        second.write_text(json.dumps(document(list(reversed(components)))))

        _normalize_cyclonedx_obom(first, architecture="arm64")
        _normalize_cyclonedx_obom(second, architecture="arm64")

        assert first.read_bytes() == second.read_bytes()

    def test_normalize_cyclonedx_obom_names_an_image_subject(self, tmp_path):
        output = tmp_path / "obom.json"
        output.write_text(json.dumps({"bomFormat": "CycloneDX", "metadata": {}}))
        subject = ObomSubject(name="ghcr.io/google/capsem/dev", version="sha256:" + "a" * 64)

        _normalize_cyclonedx_obom(output, architecture="arm64", subject=subject)

        component = json.loads(output.read_text())["metadata"]["component"]
        assert component["name"] == "ghcr.io/google/capsem/dev"
        assert component["version"] == "sha256:" + "a" * 64
        assert {"name": "capsem:guest:architecture", "value": "arm64"} in component["properties"]

    @pytest.mark.parametrize(
        "license_id, canonical",
        [
            ("bitstream-vera", "Bitstream-Vera"),
            ("BSD-1-clause", "BSD-1-Clause"),
            ("LIBTIFF", "libtiff"),
        ],
    )
    def test_normalize_cyclonedx_obom_preserves_debian_license_evidence(
        self, tmp_path, license_id, canonical
    ):
        output = tmp_path / "obom.json"
        component = {
            "type": "library",
            "name": "fonts-dejavu-core",
            "version": "2.37-6",
            "bom-ref": "font-package",
            "licenses": [
                {"license": {"id": license_id, "url": "https://example.org/license"}},
                {"license": {"id": "MIT"}},
                {"license": {"name": "Custom license"}},
            ],
        }
        output.write_text(json.dumps({"components": [component]}))
        _normalize_cyclonedx_obom(output, architecture="arm64")
        expected = dict(
            component,
            licenses=[
                {"license": {"id": canonical, "url": "https://example.org/license"}},
                {"license": {"id": "MIT"}},
                {"license": {"name": "Custom license"}},
            ],
        )
        [actual] = json.loads(output.read_text())["components"]
        actual_licenses = actual.pop("licenses")
        expected_licenses = expected.pop("licenses")
        assert actual == expected
        assert len(actual_licenses) == len(expected_licenses)
        assert {json.dumps(license, sort_keys=True) for license in actual_licenses} == {
            json.dumps(license, sort_keys=True) for license in expected_licenses
        }

    @patch("capsem_builder.image.docker.remove_image")
    @patch("capsem_builder.image.docker.extract_software_inventory")
    @patch("capsem_builder.image.docker.generate_cyclonedx_obom")
    @patch("capsem_builder.image.docker.create_erofs")
    @patch("capsem_builder.image.docker.export_container_fs")
    @patch("capsem_builder.image.docker.docker_build")
    @patch("capsem_builder.image.guestbinarycache.materialize")
    @patch("capsem_builder.image.docker.sync_container_clock")
    @patch("capsem_builder.image.docker.detect_runtime")
    def test_rootfs_build_records_export_erofs_and_inventory(
        self,
        mock_runtime,
        _mock_sync,
        mock_guest_binaries,
        _mock_docker_build,
        mock_export,
        mock_create_erofs,
        mock_generate_obom,
        mock_extract_inventory,
        _mock_remove,
        real_config,
        tmp_path,
    ):
        mock_runtime.return_value = "docker"

        def fake_guest_binaries(_build, _arch_name, _repo_root, context_dir, _names, _compiler):
            copied = []
            for binary in GUEST_BINARIES:
                path = context_dir / binary
                path.write_text(binary)
                copied.append(path)
            return copied

        def fake_export(_runtime, _tag, _platform, output_tar):
            payload = tmp_path / "rootfs-payload"
            payload.write_text("rootfs")
            with tarfile.open(output_tar, mode="w") as archive:
                archive.add(payload, arcname="usr/bin/rootfs-payload")

        def fake_erofs(_runtime, _tar_path, output_path, *_args, **_kwargs):
            output_path.write_bytes(b"erofs")

        def fake_obom(_tar_path, output_path, **_kwargs):
            output_path.write_text(
                json.dumps(
                    {
                        "bomFormat": "CycloneDX",
                        "metadata": {
                            "tools": {"components": [{"name": "cdxgen", "version": "11.0.0"}]}
                        },
                        "components": [],
                    }
                )
            )

        def fake_inventory(_runtime, _tag, _platform, _arch_name, output_dir):
            path = output_dir / "software-inventory.json"
            path.write_text(
                json.dumps(
                    {
                        "schema": "capsem.runtime_software_inventory.v1",
                        "architecture": "arm64",
                        "packages": [],
                    }
                )
            )
            return path

        mock_guest_binaries.side_effect = fake_guest_binaries
        mock_export.side_effect = fake_export
        mock_create_erofs.side_effect = fake_erofs
        mock_generate_obom.side_effect = fake_obom
        mock_extract_inventory.side_effect = fake_inventory

        dependency_id = "sha256:" + "d" * 64
        dependency_tag = asset_dependency_tag(real_config, "arm64", "rootfs")
        dependency = assetdependencies.AssetDependencyImage(
            reference=dependency_tag,
            image_id=dependency_id,
        )
        with patch(
            "capsem_builder.image.docker.require_asset_dependencies",
            return_value=dependency,
        ):
            build_image(
                real_config,
                "arm64",
                template="rootfs",
                output_dir=tmp_path,
                repo_root=PROJECT_ROOT,
            )

        records = [
            json.loads(line)
            for line in (tmp_path / "arm64" / BUILD_LEDGER_NAME).read_text().splitlines()
        ]
        assert [record["stage"] for record in records] == [
            "rootfs.config_inputs",
            "rootfs.software_inventory",
            "rootfs.export",
            "rootfs.erofs",
            "rootfs.obom",
        ]
        config_record = records[0]
        assert config_record["rendered_rootfs_inputs"]["apt_packages"]
        assert "installed_packages" not in config_record
        inventory_record = records[1]
        assert inventory_record["inputs"]["dependency_image"] == {
            "reference": dependency_tag,
            "image_id": dependency_id,
        }
        assert inventory_record["inputs"]["asset_tools_image"] == _asset_tools_image(
            real_config, PROJECT_ROOT
        )
        assert inventory_record["outputs"][0]["path"] == "software-inventory.json"
        erofs_record = records[3]
        assert erofs_record["erofs"] == {
            "compression": "lz4hc",
            "compression_level": "12",
            "cluster_size": str(real_config.build.erofs.cluster_size),
            "utils_image": _asset_tools_image(real_config, PROJECT_ROOT),
        }
        assert erofs_record["outputs"][0]["path"] == "rootfs.erofs"
        assert erofs_record["inputs"]["build_context"]["hash"]
        obom_record = records[4]
        assert obom_record["generator"] == "cdxgen"
        assert obom_record["outputs"][0]["path"] == "obom.cdx.json"

    @patch("capsem_builder.image.docker.remove_image")
    @patch("capsem_builder.image.docker.extract_kernel_assets")
    @patch("capsem_builder.image.docker.docker_build")
    @patch("capsem_builder.image.docker.sync_container_clock")
    @patch("capsem_builder.image.docker.detect_runtime")
    def test_kernel_build_records_assets(
        self,
        mock_runtime,
        _mock_sync,
        _mock_docker_build,
        mock_extract,
        _mock_remove,
        real_config,
        tmp_path,
    ):
        mock_runtime.return_value = "docker"

        def fake_extract(_runtime, _tag, _platform, output_dir):
            vmlinuz = output_dir / "vmlinuz"
            initrd = output_dir / "initrd.img"
            vmlinuz.write_bytes(b"kernel")
            initrd.write_bytes(b"initrd")
            return vmlinuz, initrd

        mock_extract.side_effect = fake_extract

        dependency_id = "sha256:" + "d" * 64
        dependency_tag = asset_dependency_tag(real_config, "arm64", "kernel")
        dependency = assetdependencies.AssetDependencyImage(
            reference=dependency_tag,
            image_id=dependency_id,
        )
        with patch(
            "capsem_builder.image.docker.require_asset_dependencies",
            return_value=dependency,
        ) as require_mock:
            build_image(
                real_config,
                "arm64",
                template="kernel",
                output_dir=tmp_path,
                repo_root=PROJECT_ROOT,
            )

        records = [
            json.loads(line)
            for line in (tmp_path / "arm64" / BUILD_LEDGER_NAME).read_text().splitlines()
        ]
        assert len(records) == 1
        assert records[0]["stage"] == "kernel.assets"
        assert records[0]["kernel_version"] == real_config.build.kernel.version
        assert records[0]["kernel_sha256"] == real_config.build.kernel.sha256
        assert _mock_docker_build.call_args.kwargs == {
            "network": BuildNetwork.NONE,
            "build_args": {"BASE": dependency_tag},
            "ci_cache": False,
        }
        assert require_mock.call_count == 2
        assert records[0]["inputs"]["dependency_image"] == {
            "reference": dependency_tag,
            "image_id": dependency_id,
        }
        assert {entry["path"] for entry in records[0]["outputs"]} == {
            "vmlinuz",
            "initrd.img",
        }


class TestErofsConfig:
    def test_config_defaults_enable_release_lz4hc(self):
        assert experimental_erofs_build_config({}, ErofsConfig()) == (
            True,
            "lz4hc",
            None,
            "12",
        )

    def test_env_cannot_disable_release_erofs(self):
        with pytest.raises(ValueError, match="EROFS build cannot be disabled"):
            experimental_erofs_build_config(
                {"CAPSEM_BUILD_EXPERIMENTAL_EROFS": "0"},
                ErofsConfig(),
            )

    def test_env_config_rejects_zstd(self):
        with pytest.raises(ValueError, match="one of: lz4, lz4hc"):
            experimental_erofs_build_config(
                {
                    "CAPSEM_BUILD_EXPERIMENTAL_EROFS": "1",
                    "CAPSEM_BUILD_EROFS_COMPRESSION": "zstd",
                    "CAPSEM_BUILD_EROFS_CLUSTER_SIZE": "65536",
                }
            )

    def test_env_config_rejects_unknown_compression(self):
        with pytest.raises(ValueError, match="CAPSEM_BUILD_EROFS_COMPRESSION"):
            experimental_erofs_build_config(
                {
                    "CAPSEM_BUILD_EXPERIMENTAL_EROFS": "1",
                    "CAPSEM_BUILD_EROFS_COMPRESSION": "brotli",
                }
            )

    @pytest.mark.parametrize("cluster_size", ("0", "4095", "4097", "1048577", "nope"))
    def test_env_config_rejects_an_invalid_cluster_size(self, cluster_size):
        with pytest.raises(ValueError, match="EROFS_CLUSTER_SIZE"):
            experimental_erofs_build_config(
                {"CAPSEM_BUILD_EROFS_CLUSTER_SIZE": cluster_size}, ErofsConfig()
            )

    def test_env_config_rejects_lz4_level(self):
        with pytest.raises(ValueError, match="not valid for lz4"):
            experimental_erofs_build_config(
                {
                    "CAPSEM_BUILD_EXPERIMENTAL_EROFS": "1",
                    "CAPSEM_BUILD_EROFS_COMPRESSION": "lz4",
                    "CAPSEM_BUILD_EROFS_COMPRESSION_LEVEL": "1",
                }
            )


class TestKernelConfig:
    def test_real_config_pins_one_exact_verified_kernel_source(self, real_config):
        declared = tomllib.loads(
            (PROJECT_ROOT / "config/docker/image/build.toml").read_text(encoding="utf-8")
        )["build"]
        kernel = declared["kernel"]

        assert re.fullmatch(r"\d+\.\d+\.\d+", kernel["version"])
        assert re.fullmatch(r"[0-9a-f]{64}", kernel["sha256"])
        assert real_config.build.kernel.version == kernel["version"]
        assert real_config.build.kernel.sha256 == kernel["sha256"]

        for arch in ("arm64", "x86_64"):
            assert "kernel_branch" not in declared["architectures"][arch]

    def test_kernel_dockerfile_verifies_the_exact_source_digest(self, real_config):
        kernel = tomllib.loads(
            (PROJECT_ROOT / "config/docker/image/build.toml").read_text(encoding="utf-8")
        )["build"]["kernel"]
        rendered = render_dockerfile(
            "Dockerfile.kernel-dependencies.j2",
            real_config,
            "arm64",
        )

        assert kernel["sha256"] in rendered
        assert "sha256sum -c" in rendered
        assert rendered.index("sha256sum -c") < rendered.index("tar xf")
        assert "ARG KERNEL_VERSION" not in rendered
        assert "ARG KERNEL_SHA256" not in rendered

    def test_real_config_defaults_erofs_lz4hc_level_12(self, real_config):
        assert real_config.build.erofs.enabled is True
        assert real_config.build.erofs.compression.value == "lz4hc"
        assert real_config.build.erofs.compression_level == 12

    @pytest.mark.parametrize("name", ["defconfig.arm64", "defconfig.x86_64"])
    def test_erofs_zstd_enabled(self, name):
        content = (PROJECT_ROOT / "config" / "docker" / "image" / "kernel" / name).read_text()
        assert "CONFIG_EROFS_FS=y" in content
        assert "CONFIG_EROFS_FS_ZIP=y" in content
        assert "CONFIG_EROFS_FS_ZIP_ZSTD=y" in content

    @pytest.mark.parametrize("name", ["defconfig.arm64", "defconfig.x86_64"])
    def test_kvm_virtio_mmio_transport_enabled(self, name):
        content = (PROJECT_ROOT / "config" / "docker" / "image" / "kernel" / name).read_text()
        assert "CONFIG_VIRTIO_MMIO=y" in content
        if name == "defconfig.x86_64":
            assert "CONFIG_VIRTIO_MMIO_CMDLINE_DEVICES=y" in content

    @pytest.mark.parametrize("name", ["defconfig.arm64", "defconfig.x86_64"])
    def test_iptables_nft_nat_redirect_enabled(self, name):
        content = (PROJECT_ROOT / "config" / "docker" / "image" / "kernel" / name).read_text()
        required = [
            "CONFIG_NETFILTER=y",
            "CONFIG_NF_TABLES=y",
            "CONFIG_NF_TABLES_IPV4=y",
            "CONFIG_NFT_NAT=y",
            "CONFIG_NFT_REDIR=y",
            "CONFIG_NETFILTER_XTABLES=y",
            "CONFIG_NFT_COMPAT=y",
            "CONFIG_NETFILTER_XT_TARGET_REDIRECT=y",
            "CONFIG_NF_NAT_REDIRECT=y",
        ]
        for symbol in required:
            assert symbol in content
        forbidden = [
            "CONFIG_NETFILTER_XTABLES_LEGACY=y",
            "CONFIG_IP_NF_IPTABLES_LEGACY=y",
            "CONFIG_IP_NF_IPTABLES=y",
            "CONFIG_IP_NF_NAT=y",
            "CONFIG_IP_NF_TARGET_REDIRECT=y",
        ]
        for symbol in forbidden:
            assert symbol not in content

    @pytest.mark.parametrize("name", ["defconfig.arm64", "defconfig.x86_64"])
    def test_network_cables_have_what_a_switched_link_needs(self, name):
        """Every cable is a tap; a container behind the VM reaches whichever
        cables exist when it sends, so its source NAT follows the outgoing
        cable's address (MASQUERADE) instead of one fixed at container start.
        Only what a cable delivers to one of the VM's own addresses is handed
        to the container (addrtype LOCAL); anything else meets the no-transit
        drop."""
        content = (PROJECT_ROOT / "config" / "docker" / "image" / "kernel" / name).read_text()
        for symbol in [
            "CONFIG_TUN=y",
            "CONFIG_VETH=y",
            "CONFIG_NF_CONNTRACK=y",
            "CONFIG_NF_NAT=y",
            "CONFIG_NETFILTER_XT_NAT=y",
            "CONFIG_NETFILTER_XT_TARGET_MASQUERADE=y",
            "CONFIG_NF_NAT_MASQUERADE=y",
            "CONFIG_NETFILTER_XT_MATCH_ADDRTYPE=y",
        ]:
            assert symbol in content, symbol
        assert "smoltcp" not in content, "the private network has no host TCP stack"

    def test_init_mounts_erofs_by_default(self):
        content = (PROJECT_ROOT / "guest" / "artifacts" / "capsem-init").read_text()
        assert "ROOTFS_TYPE=erofs" in content
        assert "ROOTFS_LABEL=erofs" in content
        assert "capsem.rootfs=erofs-dax" in content
        assert "ROOTFS_MOUNT_OPTS=ro,dax" in content
        assert 'mount -t "$ROOTFS_TYPE" -o "$ROOTFS_MOUNT_OPTS" /dev/vda /mnt/a' in content
        assert 'boot_mark "$ROOTFS_LABEL"' in content
        assert "FATAL: cannot mount /dev/vda" in content

    def test_init_watchdog_does_not_turn_health_checks_into_audit_traffic(self):
        content = (PROJECT_ROOT / "guest" / "artifacts" / "capsem-init").read_text()
        watchdog = content.split("# The guest's side of a link failure.", 1)[1]
        watchdog = watchdog.split('init_log "starting PTY agent', 1)[0]

        assert "while sleep 60; do" in watchdog
        assert "while sleep 3; do" not in watchdog
        for helper in ["cut -d.", "grep -c", "wc -l", "awk '"]:
            assert helper not in watchdog, helper
        assert "count_watch_events" in watchdog
        assert "count_lines" in watchdog
        assert "virtio_irq_count" in watchdog

    @staticmethod
    def _watchdog_event_counter() -> str:
        content = (PROJECT_ROOT / "guest" / "artifacts" / "capsem-init").read_text()
        watchdog = content.split("# The guest's side of a link failure.", 1)[1]
        watchdog = watchdog.split('init_log "starting PTY agent', 1)[0]
        start = watchdog.index("watch_event_count=0")
        end = watchdog.index("\n}\n", watchdog.index("count_watch_events() {")) + 3
        return watchdog[start:end]

    def test_init_watchdog_counts_agent_events_incrementally(self):
        """A full rescan per heartbeat is O(log size) in dash's byte-at-a-time
        read: a reconnect storm grew the agent log to ~95 MB and turned the
        watchdog into a pinned vCPU (#411). Keep one descriptor and read only
        what arrived since the previous heartbeat."""
        counter = self._watchdog_event_counter()
        body = counter.split("count_watch_events() {", 1)[1]

        assert 'exec 3< "$AGENT_STDIO_LOG"' in body
        assert "read -r watch_line <&3" in body
        assert 'done < "$AGENT_STDIO_LOG"' not in body
        assert "watch_event_count=0" not in body, "the count accumulates across heartbeats"

    @pytest.mark.skipif(shutil.which("dash") is None, reason="dash is the guest /bin/sh")
    def test_init_watchdog_incremental_count_matches_a_full_rescan(self, tmp_path):
        log = tmp_path / "agent.log"
        script = tmp_path / "count.sh"
        script.write_text(
            f'AGENT_STDIO_LOG="{log}"\n'
            + self._watchdog_event_counter()
            + "\n"
            + 'printf "%s\\n" "[capsem-agent] bridge exited" "[capsem-agent] clock set"'
            + ' >> "$AGENT_STDIO_LOG"\n'
            + "count_watch_events; echo $watch_event_count\n"
            + "printf '[capsem-agent] terminal br' >> \"$AGENT_STDIO_LOG\"\n"
            + "count_watch_events; echo $watch_event_count\n"
            + "printf 'idge: vsock read ended\\n[reconnect] ok\\n' >> \"$AGENT_STDIO_LOG\"\n"
            + "count_watch_events; echo $watch_event_count\n"
            + "count_watch_events; echo $watch_event_count\n"
        )
        result = subprocess.run(
            ["dash", str(script)], capture_output=True, text=True, check=True, timeout=30
        )

        # A partial trailing line is held until the agent finishes writing it.
        assert result.stdout.split() == ["1", "1", "3", "3"]

    @pytest.mark.skipif(shutil.which("dash") is None, reason="dash is the guest /bin/sh")
    def test_init_starts_the_agent_log_again_past_its_limit(self, tmp_path):
        """The log is on the host's disk and the agent holds it open for good."""
        content = (PROJECT_ROOT / "guest" / "artifacts" / "capsem-init").read_text()
        start = content.index("limit_agent_log() {")
        limit = content[start:content.index("\n}\n", start) + 3]
        assert "        limit_agent_log\n    done\n" in content
        log = tmp_path / "agent.log"
        script = tmp_path / "limit.sh"
        script.write_text(
            f'AGENT_STDIO_LOG="{log}"\n'
            + self._watchdog_event_counter()
            + limit
            + 'AGENT_LOG_LIMIT=20\nexec 4>>"$AGENT_STDIO_LOG"\n'
            + "echo 'bridge exited' >&4\ncount_watch_events; limit_agent_log\n"
            + "echo 'bridge exited' >&4\ncount_watch_events; limit_agent_log\n"
            + "echo 'link closed' >&4\ncount_watch_events; limit_agent_log\n"
            + "echo $watch_event_count\n"
        )
        result = subprocess.run(
            ["dash", str(script)], capture_output=True, text=True, check=True, timeout=30
        )

        assert result.stdout.split() == ["3"], "an event was missed or counted twice"
        assert (tmp_path / "agent.log.1").read_text() == "bridge exited\n" * 2
        assert log.read_text() == "link closed\n"

    def test_init_keeps_progress_off_the_blocking_serial_console(self):
        """Console bytes before the agent starts cost ~95us each on nested KVM.

        Progress goes to the host-preserved boot log once the share is up;
        the console keeps stderr, where every FATAL and WARNING line and the
        link-failure witness write. The kmsg copy of an init line is for
        dmesg: at loglevel=4 a KERN_ALERT copy was printed a second time.
        """
        content = (PROJECT_ROOT / "guest" / "artifacts" / "capsem-init").read_text()
        assert "printf '<5>[capsem-init] %s\\n'" in content
        assert "printf '<1>[capsem-init]" not in content
        assert 'exec 1>>"$GUEST_LOG_DIR/.capsem-boot.log"' in content
        for line in content.splitlines():
            if re.search(r'echo "\[capsem-init\] (FATAL|WARNING)', line):
                assert line.rstrip().endswith(">&2"), line
        watchdog = content.split("# The guest's side of a link failure.", 1)[1]
        watchdog = watchdog.split('init_log "starting PTY agent', 1)[0]
        assert watchdog.rstrip().endswith(") >&2 &"), watchdog[-80:]
        assert 'init_log "PTY agent exited with status $AGENT_STATUS" >&2' in content

    def test_init_uses_iptables_nft_only(self):
        content = (PROJECT_ROOT / "guest" / "artifacts" / "capsem-init").read_text()
        assert "iptables-nft" in content
        assert "iptables-legacy" not in content
        assert "IPTABLES=iptables-nft" in content
        # One transaction: either every redirect is in place or the boot stops.
        assert 'if ! chroot /newroot "$IPTABLES-restore" --noflush' in content
        assert "FATAL: iptables-nft-restore failed" in content
        assert '"$IPTABLES" -t nat -A' not in content

    def test_init_sizes_the_network_stack_for_ten_gigabit_cables(self):
        content = (PROJECT_ROOT / "guest" / "artifacts" / "capsem-init").read_text()
        for setting in [
            "net_tune net/core/rmem_max 67108864",
            "net_tune net/core/wmem_max 67108864",
            'net_tune net/ipv4/tcp_rmem "4096 131072 67108864"',
            'net_tune net/ipv4/tcp_wmem "4096 65536 67108864"',
            "net_tune net/core/netdev_max_backlog 30000",
            "net_tune net/ipv4/tcp_slow_start_after_idle 0",
        ]:
            assert setting in content, setting
        assert "FATAL: sysctl" in content

    def test_init_makes_a_vm_on_several_networks_speak_on_each_as_itself(self):
        """A switch drops an ARP message whose sender address is not its
        port's. By default Linux may name any local address in an ARP request
        and answer for any address on any cable, so a VM on two networks would
        lose resolution on one: announce and answer only for the cable's own."""
        content = (PROJECT_ROOT / "guest" / "artifacts" / "capsem-init").read_text()
        for setting in [
            "net_tune net/ipv4/conf/all/arp_announce 2",
            "net_tune net/ipv4/conf/all/arp_ignore 1",
        ]:
            assert setting in content, setting

    def test_init_sends_private_subnets_out_their_cables_never_to_a_proxy(self):
        """TCP to a network member rides its cable like everything else; a
        port REDIRECT that ran first would hand member traffic on 443 or 80 to
        the MITM path, so the private pool returns before any of them."""
        content = (PROJECT_ROOT / "guest" / "artifacts" / "capsem-init").read_text()
        # Only the DNS, TLS and HTTP proxies are redirect targets: no private
        # TCP listener remains for member traffic to be handed to.
        targets = set(re.findall(r"REDIRECT --to-port (\d+)", content))
        assert targets == {"1053", "10443", "10080"}, targets
        pool_return = "\n-A OUTPUT -d 10.128.0.0/9 -j RETURN"
        assert pool_return in content
        first_port_redirect = content.index("--dport 443")
        assert content.index(pool_return) < first_port_redirect
        assert content.index(pool_return) > content.index("--dport 53 ")


# ---------------------------------------------------------------------------
# Build execution: prepare_build_context
# ---------------------------------------------------------------------------


class TestPrepareBuildContext:
    def test_rootfs_context_has_all_files(self, real_config, tmp_path):
        context_dir = tmp_path / "ctx"
        context_dir.mkdir()
        prepare_build_context(
            real_config,
            "arm64",
            "Dockerfile.rootfs.j2",
            context_dir,
            PROJECT_ROOT,
        )
        # Dockerfile
        assert (context_dir / "Dockerfile").is_file()
        # CA cert
        assert (context_dir / "capsem-ca.crt").is_file()
        # Shell config
        assert (context_dir / "capsem-bashrc").is_file()
        assert (context_dir / "banner.txt").is_file()
        assert (context_dir / "tips.txt").is_file()
        # Diagnostics
        assert (context_dir / "diagnostics").is_dir()
        assert (context_dir / "capsem-doctor").is_file()
        assert (context_dir / "capsem-bench").is_file()
        assert (context_dir / "capsem_bench").is_dir()
        assert (context_dir / "capsem_bench" / "__main__.py").is_file()
        # The in-VM snapshot CLI was retired (#228).
        assert not (context_dir / "snapshots").exists()

    def test_kernel_context_has_defconfig_and_init(self, real_config, tmp_path):
        context_dir = tmp_path / "ctx"
        context_dir.mkdir()
        prepare_build_context(
            real_config,
            "arm64",
            "Dockerfile.kernel.j2",
            context_dir,
            PROJECT_ROOT,
        )
        assert (context_dir / "Dockerfile").is_file()
        assert (context_dir / "kernel" / "defconfig.arm64").is_file()
        for kernel_patch in real_config.build.kernel.patches:
            assert (context_dir / kernel_patch).is_file()
        assert (context_dir / "capsem-init").is_file()

    def test_rootfs_context_carries_only_runtime_inputs(self, real_config, tmp_path):
        context_dir = tmp_path / "ctx"
        context_dir.mkdir()
        prepare_build_context(
            real_config,
            "arm64",
            "Dockerfile.rootfs.j2",
            context_dir,
            PROJECT_ROOT,
        )
        assert "Credentials are brokered by Capsem" in (context_dir / "tips.txt").read_text()

        dependency_context = tmp_path / "dependency"
        dependency_context.mkdir()
        prepare_build_context(
            real_config,
            "arm64",
            "Dockerfile.rootfs-dependencies.j2",
            dependency_context,
            PROJECT_ROOT,
        )
        assert sorted(path.name for path in dependency_context.iterdir()) == ["Dockerfile"]

    def test_rootfs_dockerfile_content(self, real_config, tmp_path):
        context_dir = tmp_path / "ctx"
        context_dir.mkdir()
        prepare_build_context(
            real_config,
            "arm64",
            "Dockerfile.rootfs.j2",
            context_dir,
            PROJECT_ROOT,
        )
        content = (context_dir / "Dockerfile").read_text()
        assert "FROM ${BASE}" in content
        assert "FROM --platform=" not in content

    def test_kernel_dockerfile_has_version(self, real_config, tmp_path):
        context_dir = tmp_path / "ctx"
        context_dir.mkdir()
        prepare_build_context(
            real_config,
            "arm64",
            "Dockerfile.kernel.j2",
            context_dir,
            PROJECT_ROOT,
        )
        content = (context_dir / "Dockerfile").read_text()
        assert "FROM ${BASE}" in content
        dependency_context = tmp_path / "dependency"
        dependency_context.mkdir()
        prepare_build_context(
            real_config,
            "arm64",
            "Dockerfile.kernel-dependencies.j2",
            dependency_context,
            PROJECT_ROOT,
        )
        assert real_config.build.kernel.version in (dependency_context / "Dockerfile").read_text()


# ---------------------------------------------------------------------------
# Build execution: get_project_version
# ---------------------------------------------------------------------------


class TestGetProjectVersion:
    def test_reads_real_cargo_toml(self):
        version = get_project_version(PROJECT_ROOT)
        assert re.match(r"\d+\.\d+\.\d+", version)

    def test_missing_cargo_toml_raises(self, tmp_path):
        with pytest.raises(RuntimeError):
            get_project_version(tmp_path)


# ---------------------------------------------------------------------------
# Build execution: generate_checksums
# ---------------------------------------------------------------------------


class TestGenerateChecksums:
    def test_explicit_asset_version_becomes_runtime_identity(self, tmp_path):
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.erofs").write_bytes(b"rootfs")

        generate_checksums(
            tmp_path,
            "0.8.0",
            asset_version="0.8.0-0123456789ab",
        )

        manifest = json.loads((tmp_path / "manifest.json").read_text())
        assert manifest["assets"]["current"] == "0.8.0-0123456789ab"
        assert "0.8.0-0123456789ab" in manifest["assets"]["releases"]
        assert manifest["binaries"]["current"] == "0.8.0"

    def test_b3sum_and_manifest(self, tmp_path):
        # Create fake arch dirs with files
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.erofs").write_bytes(b"rootfs")
        generate_checksums(tmp_path, "0.13.0")
        # B3SUMS was written
        assert (tmp_path / "B3SUMS").exists()
        # manifest.json was written (v2 format: orthogonal assets vs binaries).
        manifest = json.loads((tmp_path / "manifest.json").read_text())
        assert manifest["format"] == 2
        assert manifest["refresh_policy"] == "24h"
        assert manifest["binaries"]["current"] == "0.13.0"
        assert "0.13.0" in manifest["binaries"]["releases"]
        asset_version = manifest["assets"]["current"]
        assert asset_version in manifest["assets"]["releases"]

    def test_manifest_reuses_release_for_identical_assets(self, tmp_path):
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.erofs").write_bytes(b"rootfs")

        generate_checksums(tmp_path, "0.13.0")
        first = json.loads((tmp_path / "manifest.json").read_text())
        generate_checksums(tmp_path, "0.13.0")
        second = json.loads((tmp_path / "manifest.json").read_text())

        assert second["assets"]["current"] == first["assets"]["current"]

    def test_digest_enrichment_does_not_mint_a_new_asset_release(self, tmp_path):
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.erofs").write_bytes(b"rootfs")

        generate_checksums(tmp_path, "0.13.0")
        manifest_path = tmp_path / "manifest.json"
        legacy = json.loads(manifest_path.read_text())
        first_version = legacy["assets"]["current"]
        for entries in legacy["assets"]["releases"][first_version]["arches"].values():
            for entry in entries.values():
                entry.pop("sha256")
        manifest_path.write_text(json.dumps(legacy, indent=2) + "\n")

        generate_checksums(tmp_path, "0.13.0")
        enriched = json.loads(manifest_path.read_text())

        assert enriched["assets"]["current"] == first_version
        assert all(
            entry.get("sha256")
            for entries in enriched["assets"]["releases"][first_version]["arches"].values()
            for entry in entries.values()
        )

    def test_manifest_increments_release_for_changed_assets(self, tmp_path):
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.erofs").write_bytes(b"rootfs")

        generate_checksums(tmp_path, "0.13.0")
        first = json.loads((tmp_path / "manifest.json").read_text())
        (arm64 / "initrd.img").write_bytes(b"changed-initrd")
        generate_checksums(tmp_path, "0.13.0")
        second = json.loads((tmp_path / "manifest.json").read_text())

        assert first["assets"]["current"].endswith(".1")
        assert second["assets"]["current"].endswith(".2")

    def test_manifest_per_arch_structure(self, tmp_path):
        """Per-arch layout produces releases[v].arches[arch][filename]={hash,size}."""
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.erofs").write_bytes(b"rootfs")
        generate_checksums(tmp_path, "0.13.0")
        manifest = json.loads((tmp_path / "manifest.json").read_text())
        asset_version = manifest["assets"]["current"]
        release = manifest["assets"]["releases"][asset_version]
        assert "arm64" in release["arches"], "per-arch key 'arm64' missing"
        arm64_entries = release["arches"]["arm64"]
        assert set(arm64_entries) == {"vmlinuz", "initrd.img", "rootfs.erofs"}
        for filename, entry in arm64_entries.items():
            assert "/" not in filename
            assert len(entry["hash"]) == 64  # blake3 hex digest
            assert len(entry["sha256"]) == 64
            assert entry["sha256"] == hashlib.sha256((arm64 / filename).read_bytes()).hexdigest()
            assert entry["size"] > 0

    def test_manifest_includes_obom_when_rootfs_build_emits_it(self, tmp_path):
        """CycloneDX OBOM is pinned as a runtime asset, not replaced by build-ledger."""
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.erofs").write_bytes(b"rootfs")
        (arm64 / "obom.cdx.json").write_text(
            json.dumps(
                {
                    "bomFormat": "CycloneDX",
                    "metadata": {
                        "tools": {"components": [{"name": "cdxgen", "version": "11.0.0"}]}
                    },
                }
            )
        )

        generate_checksums(tmp_path, "0.13.0")

        manifest = json.loads((tmp_path / "manifest.json").read_text())
        asset_version = manifest["assets"]["current"]
        arm64_entries = manifest["assets"]["releases"][asset_version]["arches"]["arm64"]
        assert "obom.cdx.json" in arm64_entries
        assert "build-ledger.log" not in arm64_entries

    def test_manifest_regen_restores_canonical_software_inventory_from_alias(self, tmp_path):
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.erofs").write_bytes(b"rootfs")
        (arm64 / "software-inventory.json").write_text(
            json.dumps({"schema": "capsem.runtime_software_inventory.v1", "packages": []})
        )
        generate_checksums(tmp_path, "0.13.0")
        manifest = json.loads((tmp_path / "manifest.json").read_text())
        asset_version = manifest["assets"]["current"]
        digest = manifest["assets"]["releases"][asset_version]["arches"]["arm64"][
            "software-inventory.json"
        ]["hash"]
        alias = arm64 / f"software-inventory-{digest[:16]}.json"
        shutil.copy2(arm64 / "software-inventory.json", alias)
        (arm64 / "software-inventory.json").unlink()

        generate_checksums(tmp_path, "0.13.0")

        assert (arm64 / "software-inventory.json").read_bytes() == alias.read_bytes()
        b3sums = (tmp_path / "B3SUMS").read_text()
        assert "arm64/software-inventory.json" in b3sums

    def test_manifest_flat_fallback(self, tmp_path):
        """Flat layout (no arch subdirs) still populates an arches entry."""
        (tmp_path / "vmlinuz").write_bytes(b"kernel")
        (tmp_path / "initrd.img").write_bytes(b"initrd")
        (tmp_path / "rootfs.erofs").write_bytes(b"rootfs")
        generate_checksums(tmp_path, "0.13.0")
        manifest = json.loads((tmp_path / "manifest.json").read_text())
        asset_version = manifest["assets"]["current"]
        arches = manifest["assets"]["releases"][asset_version]["arches"]
        # Flat layout stores entries under a single "unknown" arch key.
        assert len(arches) == 1
        (only_arch,) = arches
        filenames = set(arches[only_arch])
        assert filenames == {"vmlinuz", "initrd.img", "rootfs.erofs"}

    def test_manifest_multi_arch(self, tmp_path):
        """Both arm64 and x86_64 subdirs produce both arch keys."""
        for arch in ("arm64", "x86_64"):
            d = tmp_path / arch
            d.mkdir()
            (d / "vmlinuz").write_bytes(f"kernel-{arch}".encode())
            (d / "initrd.img").write_bytes(f"initrd-{arch}".encode())
            (d / "rootfs.erofs").write_bytes(f"rootfs-{arch}".encode())
        generate_checksums(tmp_path, "0.13.0")
        manifest = json.loads((tmp_path / "manifest.json").read_text())
        asset_version = manifest["assets"]["current"]
        arches = manifest["assets"]["releases"][asset_version]["arches"]
        assert set(arches) == {"arm64", "x86_64"}
        for arch in ("arm64", "x86_64"):
            assert set(arches[arch]) == {"vmlinuz", "initrd.img", "rootfs.erofs"}
        arm_hashes = {entry["hash"] for entry in arches["arm64"].values()}
        x86_hashes = {entry["hash"] for entry in arches["x86_64"].values()}
        assert arm_hashes.isdisjoint(x86_hashes)

    def test_manifest_prefers_erofs_when_both_rootfs_formats_exist(self, tmp_path):
        """EROFS is the canonical rootfs when both modern and legacy files exist."""
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.erofs").write_bytes(b"erofs")
        (arm64 / "rootfs.squashfs").write_bytes(b"squashfs")

        generate_checksums(tmp_path, "0.13.0")

        b3sums = (tmp_path / "B3SUMS").read_text()
        assert "arm64/rootfs.erofs" in b3sums
        assert "arm64/rootfs.squashfs" not in b3sums

        manifest = json.loads((tmp_path / "manifest.json").read_text())
        asset_version = manifest["assets"]["current"]
        entries = manifest["assets"]["releases"][asset_version]["arches"]["arm64"]
        assert "rootfs.erofs" in entries
        assert "rootfs.squashfs" not in entries

    def test_manifest_rejects_squashfs_when_erofs_is_absent(self, tmp_path):
        """A squashfs-only asset directory must not mint a release manifest."""
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")
        (arm64 / "rootfs.squashfs").write_bytes(b"rootfs")

        with pytest.raises(FileNotFoundError, match=r"rootfs.erofs"):
            generate_checksums(tmp_path, "0.13.0")

    def test_manifest_rejects_rootfs_only_arch(self, tmp_path):
        """A rootfs-only partial build must not clobber a bootable manifest."""
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "rootfs.erofs").write_bytes(b"rootfs")

        with pytest.raises(FileNotFoundError, match="vmlinuz"):
            generate_checksums(tmp_path, "0.13.0")

    def test_manifest_rejects_kernel_only_arch(self, tmp_path):
        """A kernel-only partial build must not mint a rootfs-less manifest."""
        arm64 = tmp_path / "arm64"
        arm64.mkdir()
        (arm64 / "vmlinuz").write_bytes(b"kernel")
        (arm64 / "initrd.img").write_bytes(b"initrd")

        with pytest.raises(FileNotFoundError, match=r"rootfs.erofs"):
            generate_checksums(tmp_path, "0.13.0")


class TestBuildAllArchitectures:
    def test_kernel_only_template_does_not_generate_full_asset_manifest(
        self, real_config, tmp_path
    ):
        """Kernel-only CI primitive must not require rootfs.erofs before rootfs build runs."""
        with (
            patch("capsem_builder.image.docker.build_image") as build_image_mock,
            patch("capsem_builder.image.docker.detect_runtime", return_value="docker"),
            patch("capsem_builder.image.docker.run_cmd"),
            patch("capsem_builder.image.docker.generate_checksums") as checksums,
            patch("capsem_builder.image.docker.get_project_version", return_value="0.13.0"),
        ):
            build_all_architectures(
                real_config,
                template="kernel",
                output_dir=tmp_path,
                repo_root=PROJECT_ROOT,
            )

        assert build_image_mock.call_count == len(real_config.build.architectures)
        checksums.assert_not_called()

    def test_rootfs_template_generates_full_asset_manifest(self, real_config, tmp_path):
        with (
            patch("capsem_builder.image.docker.build_image"),
            patch("capsem_builder.image.docker.detect_runtime", return_value="docker"),
            patch("capsem_builder.image.docker.run_cmd"),
            patch("capsem_builder.image.docker.generate_checksums") as checksums,
            patch("capsem_builder.image.docker.get_project_version", return_value="0.13.0"),
        ):
            build_all_architectures(
                real_config,
                template="rootfs",
                output_dir=tmp_path,
                repo_root=PROJECT_ROOT,
            )

        checksums.assert_called_once_with(
            tmp_path, "0.13.0", arches=list(real_config.build.architectures)
        )


# ---------------------------------------------------------------------------
# Build execution: agent compilation
# ---------------------------------------------------------------------------


class TestContainerCompileAgent:
    """Tests for container_compile_agent() -- single-container build."""

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime")
    def test_arm64_uses_correct_platform_and_volumes(
        self, mock_detect, mock_run, real_config, tmp_path
    ):
        mock_detect.return_value = "docker"
        repo_root = tmp_path / "repo"
        repo_root.mkdir()
        _seed_guest_rust_builder_inputs(repo_root, real_config)
        output_dir = tmp_path / "output"

        def side_effect(cmd, **kwargs):
            # Simulate container creating binaries in bind-mounted output
            for b in GUEST_BINARIES:
                (output_dir / b).write_bytes(b"binary content")
            platform = guestbuilder.environment(real_config.build, "arm64").docker_platform
            return MagicMock(stdout=f"{platform}\n" if "inspect" in cmd else "")

        mock_run.side_effect = side_effect

        binaries = container_compile_agent(
            real_config.build,
            "arm64",
            repo_root,
            output_dir,
        )

        assert len(binaries) == len(GUEST_BINARIES)
        # Two calls: `docker image inspect` pre-check, then the actual `docker run`.
        assert mock_run.call_count == 2
        run_cmd = mock_run.call_args_list[-1][0][0]
        assert "docker" in run_cmd
        assert "--platform" in run_cmd
        # The *host's* platform, not the target's: a foreign target is
        # cross-compiled in a host-platform image rather than emulated in its
        # own, so spelling `linux/arm64` here would assert the runner's CPU.
        resolved = guestbuilder.environment(real_config.build, "arm64")
        assert resolved.docker_platform in run_cmd
        if resolved.cross:
            # The container owns its toolchain settings; they are never read
            # out of the tree, because `.cargo/config.toml` is developer-host
            # configuration that is wrong inside the musl builder.
            joined = " ".join(run_cmd)
            assert "CC_aarch64_unknown_linux_musl=clang" in joined
            assert "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld" in joined
        # No named volumes. These were `capsem-agent-target-arm64`,
        # `capsem-cargo-registry` and `capsem-cargo-git`; the caches now live
        # in the image and the build directory is an anonymous volume, so
        # nothing here carries state from one run into the next.
        assert "capsem-agent-target" not in str(run_cmd)
        assert "capsem-cargo" not in str(run_cmd)
        assert "capsem-rustup" not in str(run_cmd)
        assert "-v" in run_cmd, "the build directory left the container"

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime")
    def test_x86_64_uses_correct_platform_and_volumes(
        self, mock_detect, mock_run, real_config, tmp_path
    ):
        mock_detect.return_value = "docker"
        repo_root = tmp_path / "repo"
        repo_root.mkdir()
        _seed_guest_rust_builder_inputs(repo_root, real_config)
        output_dir = tmp_path / "output"

        def side_effect(cmd, **kwargs):
            for b in GUEST_BINARIES:
                (output_dir / b).write_bytes(b"binary content")
            platform = guestbuilder.environment(real_config.build, "x86_64").docker_platform
            return MagicMock(stdout=f"{platform}\n" if "inspect" in cmd else "")

        mock_run.side_effect = side_effect

        container_compile_agent(real_config.build, "x86_64", repo_root, output_dir)

        # Last call is the actual `docker run`; prior calls may include
        # `docker image inspect` preflight.
        cmd = mock_run.call_args_list[-1][0][0]
        assert "docker" in cmd
        # The host's platform again. On an amd64 host this is the native lane
        # and resolves to linux/amd64; on Apple Silicon it is x86_64 that gets
        # crossed, which is the emulated lane this replaces there.
        assert guestbuilder.environment(real_config.build, "x86_64").docker_platform in cmd
        # No named volumes, as with arm64: the caches live in the image and
        # the build directory is anonymous, so nothing carries state between
        # runs.
        assert "capsem-agent-target" not in str(cmd)
        assert "capsem-cargo" not in str(cmd)

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime")
    def test_missing_binary_raises(self, mock_detect, mock_run, real_config, tmp_path):
        mock_detect.return_value = "docker"
        repo_root = tmp_path / "repo"
        repo_root.mkdir()
        _seed_guest_rust_builder_inputs(repo_root, real_config)
        output_dir = tmp_path / "output"
        # Container runs but doesn't create binaries (simulates build failure)
        platform = guestbuilder.environment(real_config.build, "arm64").docker_platform
        mock_run.side_effect = lambda cmd, **_kwargs: MagicMock(
            stdout=f"{platform}\n" if "inspect" in cmd else ""
        )

        with pytest.raises(RuntimeError, match="Expected binary not found"):
            container_compile_agent(
                real_config.build,
                "arm64",
                repo_root,
                output_dir,
            )

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime")
    def test_empty_binary_raises(self, mock_detect, mock_run, real_config, tmp_path):
        mock_detect.return_value = "docker"
        repo_root = tmp_path / "repo"
        repo_root.mkdir()
        _seed_guest_rust_builder_inputs(repo_root, real_config)
        output_dir = tmp_path / "output"

        def side_effect(cmd, **kwargs):
            for b in GUEST_BINARIES:
                (output_dir / b).write_bytes(b"")  # empty
            platform = guestbuilder.environment(real_config.build, "arm64").docker_platform
            return MagicMock(stdout=f"{platform}\n" if "inspect" in cmd else "")

        mock_run.side_effect = side_effect

        with pytest.raises(RuntimeError, match="Binary is empty"):
            container_compile_agent(
                real_config.build,
                "arm64",
                repo_root,
                output_dir,
            )


class TestContainerCompileAgentShellScript:
    """Verify the script passed to POSIX sh in container builds.

    The script symlinks most of /src into /build, keeps the checked-in lockfile,
    and handles the writable cache/target/crates trees separately.
    Regression: symlinked crates broke workspace resolution inside the container.
    """

    def _extract_shell_script(self, mock_run, real_config, tmp_path):
        """Run container_compile_agent and return the sh -c script string."""
        _seed_guest_rust_builder_inputs(tmp_path / "repo", real_config)

        def run(cmd, **_kwargs):
            if "inspect" in cmd:
                platform = guestbuilder.environment(real_config.build, "arm64").docker_platform
                return MagicMock(stdout=f"{platform}\n")
            for binary in GUEST_BINARIES:
                (tmp_path / "output" / binary).write_bytes(b"elf")
            return MagicMock(stdout="")

        mock_run.side_effect = run
        container_compile_agent(
            real_config.build,
            "arm64",
            tmp_path / "repo",
            tmp_path / "output",
        )
        # Find the `docker run` invocation (skip any `docker image inspect` pre-check).
        for call in mock_run.call_args_list:
            cmd = call[0][0]
            if "run" in cmd:
                assert cmd[-3:-1] == ["sh", "-c"]
                return cmd[-1]  # sh -c argument is the last element
        raise AssertionError("no `docker run` call recorded")

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime", return_value="docker")
    def test_shell_excludes_crates_from_symlinks(self, _det, mock_run, real_config, tmp_path):
        (tmp_path / "repo").mkdir()
        script = self._extract_shell_script(mock_run, real_config, tmp_path)
        assert '[ "$b" != crates ]' in script

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime", return_value="docker")
    def test_shell_copies_crates_with_cp(self, _det, mock_run, real_config, tmp_path):
        (tmp_path / "repo").mkdir()
        script = self._extract_shell_script(mock_run, real_config, tmp_path)
        assert "cp -r /src/crates /build/crates" in script

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime", return_value="docker")
    def test_shell_excludes_target_from_symlinks(self, _det, mock_run, real_config, tmp_path):
        (tmp_path / "repo").mkdir()
        script = self._extract_shell_script(mock_run, real_config, tmp_path)
        assert '[ "$b" != target ]' in script

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime", return_value="docker")
    def test_shell_includes_checked_in_cargo_lock(self, _det, mock_run, real_config, tmp_path):
        (tmp_path / "repo").mkdir()
        script = self._extract_shell_script(mock_run, real_config, tmp_path)
        assert '[ "$b" != Cargo.lock ]' not in script

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime", return_value="docker")
    def test_shell_copies_all_binaries_to_output(self, _det, mock_run, real_config, tmp_path):
        (tmp_path / "repo").mkdir()
        script = self._extract_shell_script(mock_run, real_config, tmp_path)
        for binary in GUEST_BINARIES:
            assert (
                f"cp /build/target/aarch64-unknown-linux-musl/release/{binary} /output/{binary}"
                in script
            )

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime", return_value="docker")
    def test_shell_lists_all_binaries_for_verification(self, _det, mock_run, real_config, tmp_path):
        (tmp_path / "repo").mkdir()
        script = self._extract_shell_script(mock_run, real_config, tmp_path)
        for binary in GUEST_BINARIES:
            assert f"ls -l /output/{binary}" in script

    @patch("capsem_builder.image.docker.run_cmd")
    @patch("capsem_builder.image.docker.detect_runtime", return_value="docker")
    def test_shell_builds_capsem_agent_package(self, _det, mock_run, real_config, tmp_path):
        (tmp_path / "repo").mkdir()
        script = self._extract_shell_script(mock_run, real_config, tmp_path)
        assert (
            "cargo build --locked --offline --release --target "
            "aarch64-unknown-linux-musl -p capsem-agent"
        ) in script


class TestPrepareBuildContextArtifacts:
    """Tests for rootfs artifact handling in prepare_build_context.

    Verifies that ROOTFS_SCRIPTS entries are copied when present and
    silently skipped when missing, and that directory artifacts (diagnostics,
    capsem_bench) behave the same way.
    """

    @pytest.fixture
    def fake_repo(self, tmp_path):
        """Build a minimal fake repo root with all rootfs build context files."""
        repo = tmp_path / "repo"
        artifacts = repo / "guest" / "artifacts"
        artifacts.mkdir(parents=True)
        ca_resources = repo / "crates" / "capsem-core" / "resources" / "ca"
        ca_resources.mkdir(parents=True)
        (ca_resources / "capsem-ca.crt").write_text("fake cert")
        for name in ("capsem-bashrc", "banner.txt", "tips.txt"):
            (artifacts / name).write_text(f"content of {name}")
        for name in ROOTFS_SCRIPTS:
            (artifacts / name).write_text(f"content of {name}")
        diag = artifacts / "diagnostics"
        diag.mkdir()
        (diag / "conftest.py").write_text("# diag conf")
        (diag / "test_sandbox.py").write_text("# diag test")
        bench = artifacts / "capsem_bench"
        bench.mkdir()
        (bench / "__main__.py").write_text("# bench main")
        (bench / "disk.py").write_text("# disk bench")
        return repo

    def fake_guest_config(self, real_config, fake_repo):
        """Point the backend image spec at the fake guest workspace."""
        return real_config.model_copy(update={"guest_dir_path": str(fake_repo / "guest")})

    def test_missing_rootfs_artifact_silently_skipped(self, real_config, fake_repo, tmp_path):
        # Remove one ROOTFS_SCRIPT from fake repo
        (fake_repo / "guest" / "artifacts" / "capsem-bench").unlink()
        ctx = tmp_path / "ctx"
        ctx.mkdir()
        config = self.fake_guest_config(real_config, fake_repo)
        prepare_build_context(config, "arm64", "Dockerfile.rootfs.j2", ctx, fake_repo)
        assert not (ctx / "capsem-bench").exists()
        # Other artifacts still copied
        assert (ctx / "capsem-doctor").is_file()

    def test_all_rootfs_artifacts_copied_when_present(self, real_config, fake_repo, tmp_path):
        ctx = tmp_path / "ctx"
        ctx.mkdir()
        config = self.fake_guest_config(real_config, fake_repo)
        prepare_build_context(config, "arm64", "Dockerfile.rootfs.j2", ctx, fake_repo)
        for name in ROOTFS_SCRIPTS:
            assert (ctx / name).is_file(), f"{name} not copied to build context"

    def test_missing_diagnostics_dir_no_crash(self, real_config, fake_repo, tmp_path):
        shutil.rmtree(fake_repo / "guest" / "artifacts" / "diagnostics")
        ctx = tmp_path / "ctx"
        ctx.mkdir()
        config = self.fake_guest_config(real_config, fake_repo)
        prepare_build_context(config, "arm64", "Dockerfile.rootfs.j2", ctx, fake_repo)
        assert not (ctx / "diagnostics").exists()

    def test_missing_bench_pkg_dir_no_crash(self, real_config, fake_repo, tmp_path):
        shutil.rmtree(fake_repo / "guest" / "artifacts" / "capsem_bench")
        ctx = tmp_path / "ctx"
        ctx.mkdir()
        config = self.fake_guest_config(real_config, fake_repo)
        prepare_build_context(config, "arm64", "Dockerfile.rootfs.j2", ctx, fake_repo)
        assert not (ctx / "capsem_bench").exists()


class TestRootfsArtifactConstants:
    """Consistency checks for ROOTFS_SCRIPTS and ROOTFS_SCRIPT_DIRS."""

    def test_rootfs_artifacts_no_duplicates(self):
        assert len(ROOTFS_SCRIPTS) == len(set(ROOTFS_SCRIPTS))

    def test_rootfs_artifact_dirs_no_duplicates(self):
        from capsem_builder.image.docker import ROOTFS_SCRIPT_DIRS

        assert len(ROOTFS_SCRIPT_DIRS) == len(set(ROOTFS_SCRIPT_DIRS))

    def test_all_rootfs_artifacts_have_copy_in_template(self, rendered_arm64):
        """Every ROOTFS_SCRIPTS entry must have a COPY and a chmod line."""
        for artifact in ROOTFS_SCRIPTS:
            assert f"COPY {artifact} " in rendered_arm64, (
                f"{artifact} missing COPY line in Dockerfile.rootfs.j2"
            )
            assert "chmod" in rendered_arm64 and artifact in rendered_arm64, (
                f"{artifact} missing chmod line in Dockerfile.rootfs.j2"
            )

    def test_protocol_benchmark_rust_binary_is_mandatory_guest_binary(self):
        assert "capsem-bench-rs" in GUEST_BINARIES
        assert "capsem-bench" in ROOTFS_SCRIPTS


class TestCrossCompileAgent:
    """Tests for host/target-aware guest binary compilation dispatch."""

    @patch("capsem_builder.image.docker.sys")
    @patch("capsem_builder.image.docker.container_compile_agent")
    def test_delegates_to_container_on_darwin(
        self, mock_container, mock_sys, real_config, tmp_path
    ):
        mock_sys.platform = "darwin"
        mock_container.return_value = []
        cross_compile_agent(real_config.build, "arm64", tmp_path, tmp_path / "out")
        mock_container.assert_called_once_with(
            real_config.build,
            "arm64",
            tmp_path,
            tmp_path / "out",
        )

    @patch("capsem_builder.image.docker.container_compile_agent")
    def test_native_on_linux_uses_sealed_container(
        self,
        mock_container,
        real_config,
        tmp_path,
    ):
        mock_container.return_value = []

        cross_compile_agent(real_config.build, "arm64", tmp_path, tmp_path / "out")

        mock_container.assert_called_once_with(
            real_config.build,
            "arm64",
            tmp_path,
            tmp_path / "out",
        )

    @pytest.mark.parametrize(
        ("host_machine", "rust_target"),
        [
            ("x86_64", "aarch64-unknown-linux-musl"),
            ("amd64", "aarch64-unknown-linux-musl"),
            ("aarch64", "x86_64-unknown-linux-musl"),
            ("arm64", "x86_64-unknown-linux-musl"),
        ],
    )
    @patch("capsem_builder.image.docker.container_compile_agent")
    @patch("capsem_builder.image.docker.sys")
    def test_foreign_target_on_linux_delegates_to_architecture_matched_container(
        self,
        mock_sys,
        mock_container,
        host_machine,
        rust_target,
        real_config,
        tmp_path,
    ):
        mock_sys.platform = "linux"
        mock_container.return_value = []

        arch_name = "arm64" if rust_target.startswith("aarch64-") else "x86_64"
        with patch("capsem_builder.image.docker.platform.machine", return_value=host_machine):
            result = cross_compile_agent(
                real_config.build,
                arch_name,
                tmp_path,
                tmp_path / "out",
            )

        assert result == []
        mock_container.assert_called_once_with(
            real_config.build,
            arch_name,
            tmp_path,
            tmp_path / "out",
        )

    @pytest.mark.parametrize(
        ("host_machine", "rust_target"),
        [
            ("aarch64", "aarch64-unknown-linux-musl"),
            ("arm64", "aarch64-unknown-linux-musl"),
            ("x86_64", "x86_64-unknown-linux-musl"),
            ("amd64", "x86_64-unknown-linux-musl"),
        ],
    )
    @patch("capsem_builder.image.docker.container_compile_agent")
    def test_native_host_aliases_still_use_sealed_container(
        self,
        mock_container,
        host_machine,
        rust_target,
        real_config,
        tmp_path,
    ):
        mock_container.return_value = []
        output_dir = tmp_path / "out"

        arch_name = "arm64" if rust_target.startswith("aarch64-") else "x86_64"
        with patch("capsem_builder.image.docker.platform.machine", return_value=host_machine):
            cross_compile_agent(real_config.build, arch_name, tmp_path, output_dir)

        mock_container.assert_called_once_with(
            real_config.build,
            arch_name,
            tmp_path,
            output_dir,
        )
