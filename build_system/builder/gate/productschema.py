"""What `config/gate.toml` says about the product being installed and shipped.

Split out of `configschema`, which had grown to carry both the shapes the
harness needs to describe *itself* -- architectures, storage phases, pidfile
policy, the environment protocol -- and the shapes describing what the
machinery produces and installs. The seam is the same one `buildschema` sits
on: whether a section is about the machinery or about what it makes.

`configschema` keeps `Strict` and the harness-facing families, and this holds
the install layout, the guest the proof runs as, the package rail, the asset
manifest, and the three files a bootable tree is made of.
"""

from __future__ import annotations

from pathlib import PurePosixPath
from typing import Literal

from pydantic import Field, PositiveInt, model_validator

from ..policy.dockerpolicy import BuildNetwork, ContainerNetwork
from .configschema import SafeToken, Strict


class InstallLayout(Strict):
    assets: str
    channel: str
    packages: str
    glowup: str
    glowup_evidence: str
    extra_owned_paths: tuple[str, ...]

    def owned_paths(self, mount: str) -> tuple[str, ...]:
        """Everything the container writes as its own user."""
        return tuple(
            f"{mount}/{path}"
            for path in (
                self.assets,
                self.channel,
                self.packages,
                self.glowup,
                self.glowup_evidence,
                *self.extra_owned_paths,
            )
        )

    def owned_parent_paths(self, mount: str) -> tuple[str, ...]:
        """Directory entries the container user must be able to replace."""
        return tuple(
            dict.fromkeys(str(PurePosixPath(path).parent) for path in self.owned_paths(mount))
        )


class GuestUser(Strict):
    """The unprivileged container user, and the paths it may write to.

    Every path here has to stay off the bind mount: `/src` belongs to the host
    uid, so anything this user writes there fails with EACCES on Linux and only
    on Linux -- which is why four separate release-gate failures had this one
    shape.
    """

    name: str
    home: str
    runtime_dir: str
    tmp: str
    pytest_cache: str
    asset_manifest: str


class InstallSuite(Strict):
    path: str
    glowup_script: str
    macos_tart_glowup_script: str
    macos_report_check: str
    serve_script: str
    sbom_script: str
    web_surface_script: str
    runtime_dependencies_script: str
    runtime_dependencies_config: str
    package_name: str


class AptSnapshotConfig(Strict):
    """The one immutable Ubuntu archive selected by every helper rail."""

    base: str
    id: str
    configure_script: str
    update_timeout_seconds: PositiveInt
    install_timeout_seconds: PositiveInt
    request_timeout_seconds: PositiveInt
    retries: PositiveInt
    download_concurrency: PositiveInt = Field(le=16)


class InstallBuilderConfig(Strict):
    dockerfile: str
    tag_template: str
    source_tag_template: str
    source_identity_file: str
    identity_inputs: tuple[str, ...]
    identity_globs: tuple[str, ...]
    materialize_build_network: Literal[BuildNetwork.DEFAULT]
    source_build_network: Literal[BuildNetwork.NONE]
    cargo_store: str
    pnpm_store: str
    apt_lists_cache_id: SafeToken
    apt_archives_cache_id: SafeToken
    apt_packages: tuple[str, ...]


class InstallPreviewConfig(Strict):
    release_url: str
    release_socket: str
    install_url: str
    install_socket: str
    update_url: str
    update_path: str
    temporary_root: str
    temporary_prefix: str
    host_socket: str
    guest_socket: str
    relay_script: str
    proxy_variables: tuple[str, ...]
    no_proxy_variables: tuple[str, ...]
    no_proxy: str


class InstallConfig(Strict):
    builder: InstallBuilderConfig
    preview: InstallPreviewConfig
    container: str
    generated_inputs: tuple[str, ...]
    image: str
    dockerfile: str
    context: str
    smoke_network: Literal[ContainerNetwork.NONE]
    smoke_hostname: Literal["localhost"]
    venv: str
    source_cli: str
    mount: str
    release_fixture_input_mount: str
    release_fixture_guest_dir: str
    runtime_network: Literal[ContainerNetwork.NONE]
    channel: str
    manifest_version: str
    local_macos_package_script: str
    local_macos_installer: tuple[str, ...]
    local_macos_target: str
    systemd_ready_attempts: int
    systemd_ready_interval_seconds: float
    serve_ready_file: str
    serve_ready_attempts: int
    serve_ready_interval_seconds: float
    vm_devices: tuple[str, ...]
    optional_vm_devices: tuple[str, ...]
    vm_device_setup_script: str
    rosetta_binfmt: str
    systemd_command: str
    cgroup_path: str
    tmpfs_paths: tuple[str, ...]
    failure_storage_commands: tuple[tuple[str, ...], ...]
    bin_dir: str
    installed_capsem: str
    capsem_home: str
    manifest_name: str
    sbom_name: str
    candidate_prefix: str
    file_url_scheme: str
    release_site_dir: str
    test_output_root: str
    install_log_glob: str
    preinstall_root: str
    admin_relative: str
    request_script: str
    graph_manifest: str
    legacy_projection: str
    selected_inputs_dir: str
    proof_content_mount: str
    proof_assets_name: str
    package_runtime_packages: tuple[str, ...]
    package_preinstall_packages: tuple[SafeToken, ...] = Field(min_length=1)
    layout: InstallLayout
    guest_user: GuestUser
    suite: InstallSuite

    @model_validator(mode="after")
    def _sealed_input_authority_is_consistent(self) -> InstallConfig:
        runtime = self.package_runtime_packages
        if not runtime or len(runtime) != len(set(runtime)):
            raise ValueError("install package_runtime_packages must be non-empty and unique")
        preinstall = self.package_preinstall_packages
        if len(preinstall) != len(set(preinstall)):
            raise ValueError("install package_preinstall_packages must be unique")
        if any(name not in self.builder.apt_packages for name in preinstall):
            raise ValueError("install helper apt_packages omit preinstall dependencies")
        missing = tuple(name for name in runtime if name not in self.builder.apt_packages)
        if missing:
            raise ValueError(
                "install helper apt_packages omit package runtime dependencies: "
                + ", ".join(missing)
            )
        inputs = self.selected_inputs_dir
        if not inputs or inputs.startswith("/") or ".." in inputs.split("/"):
            raise ValueError("install selected_inputs_dir must stay beneath its content root")
        source_cli = PurePosixPath(self.source_cli)
        if not source_cli.is_absolute() or source_cli == PurePosixPath(self.installed_capsem):
            raise ValueError(
                "install source_cli must be an absolute path distinct from installed_capsem"
            )
        return self

    @property
    def preinstall_admin(self) -> str:
        return f"{self.preinstall_root}/{self.admin_relative}"

    @property
    def venv_python(self) -> str:
        """The exact interpreter materialized inside the sealed helper."""
        return str(PurePosixPath(self.venv) / "bin" / "python")

    @property
    def proof_assets_mount(self) -> str:
        return str(PurePosixPath(self.proof_content_mount) / self.proof_assets_name)


class PackageProof(Strict):
    container: str
    systemd_ready_attempts: int
    verify_script: str
    shell_proof_script: str
    shell_marker: str
    session_name: str
    shell_timeout_seconds: int
    binaries: tuple[str, ...]
    binaries_without_version: tuple[str, ...]
    status_requires: tuple[str, ...]

    @property
    def versioned_binaries(self) -> tuple[str, ...]:
        return tuple(name for name in self.binaries if name not in self.binaries_without_version)


class PackageSigningConfig(Strict):
    """Where the local Tauri signing material lives, and how it is exported."""

    directory: str
    key: str
    password: str
    key_variable: str
    password_variable: str


class PackageBuilderConfig(Strict):
    dockerfile: str
    tag_template: str
    identity_inputs: tuple[str, ...]
    identity_globs: tuple[str, ...]
    materialize_build_network: Literal[BuildNetwork.DEFAULT]
    source_build_network: Literal[BuildNetwork.NONE]
    runtime_network: Literal[ContainerNetwork.NONE]
    cargo_store: str
    pnpm_store: str
    apt_lists_cache_id: SafeToken
    apt_archives_cache_id: SafeToken


class PreinstallResourceConfig(Strict):
    """Finite package budgets, not a claim about every dpkg version's limits."""

    max_binary_bytes: PositiveInt
    max_encoded_bytes: PositiveInt
    max_script_bytes: PositiveInt
    max_control_bytes: PositiveInt
    timeout_seconds: PositiveInt
    terminate_grace_seconds: PositiveInt

    @model_validator(mode="after")
    def coherent(self) -> PreinstallResourceConfig:
        encoded = 4 * ((self.max_binary_bytes + 2) // 3)
        if self.max_encoded_bytes < encoded + (encoded + 75) // 76:
            raise ValueError("preinstall encoded budget cannot hold its binary budget")
        if not self.max_control_bytes > self.max_script_bytes > self.max_encoded_bytes:
            raise ValueError("preinstall control/script/encoded budgets must be strictly ordered")
        if self.terminate_grace_seconds >= self.timeout_seconds:
            raise ValueError("preinstall cleanup grace must be shorter than its deadline")
        return self


class PackageConfig(Strict):
    preinstall_resource: PreinstallResourceConfig
    builder: PackageBuilderConfig
    signing: PackageSigningConfig
    manifest_variable: str
    channel_variable: str
    require_proof_variable: str
    builder_image: str
    build_script: str
    proof_selector: str
    release_inputs_name: str
    default_manifest_url: str
    channels: tuple[str, ...]
    default_channel: str
    toolchain_pin: str
    clock_script: str
    cargo_target_mount: str
    cargo_target_volume: str
    package_suffix: str
    lane_container: str
    generated_inputs: tuple[str, ...]
    lane_dockerfile: str
    lane_image: str
    writable_paths: tuple[str, ...]
    container_output_dir: str
    container_output_contents: str
    proof: PackageProof
