"""The install gate's order, which is the only place its defect was visible.

`capsem-admin` authors the release graph and ships inside the package under
test. The shell resolved that circle by installing first and authoring
afterwards, so the postinst ran with no manifest request to read -- and did not
fail. `capsem_resolve_install_manifest` falls back to the URL baked into the
package when the request file is absent, so the whole-world *local* proof was
hydrating from `release.capsem.org`, and reported a product failure when those
public artifacts were retired.

None of that is visible in any single command. It is visible only in the
sequence, which is why these tests assert on the sequence.
"""

from __future__ import annotations

import json
import re
import shutil
import socket
import tempfile
from pathlib import Path

import pytest
from capsem_builder.gate import config as gate_config
from capsem_builder.gate.content import LocalInstallContent, RuntimeContent, SelectedInstallContent
from capsem_builder.gate.docker import Docker
from capsem_builder.gate.errors import GateError
from capsem_builder.gate.install import InstallGate
from capsem_builder.gate.installcontainer import InstallContainer
from capsem_builder.gate.installfixture import (
    PreviewInstallFixture,
    preview_egress,
    transition_preview,
)
from capsem_builder.gate.installproof import InstallProof
from capsem_builder.gate.pairedpreview import suite_pairing_inputs
from capsem_builder.gate.releaseauthoring import author_binary_graph, author_native_candidate
from capsem_builder.gate.releasegraph import ReleaseGraph
from capsem_builder.gate.sourcecommit import SourceCommit
from capsem_builder.release.tools.release_fixture_server import (
    CERTIFICATE_FILE,
    FIXTURE_TLS_DIR_ENV,
    HOSTNAME_FILE,
    PRIVATE_KEY_FILE,
)
from capsem_builder.release.tools.staging_fixture_tunnel import (
    PREVIEW_HOST,
    PREVIEW_PROXY,
    RELAY_PORT,
)
from helpers.gate import RecordingRunner
from runtime_content import materialize_required_artifacts

PROJECT_ROOT = Path(__file__).resolve().parents[3]
CONFIG = gate_config.load(PROJECT_ROOT)
INSTALL = CONFIG.install
PREVIEW = INSTALL.preview
LAYOUT = INSTALL.layout
SERVE_READY_FILE = INSTALL.serve_ready_file
PREINSTALL_ADMIN = INSTALL.preinstall_admin
SOURCE_COMMIT = SourceCommit("0" * 40)
PREVIEW_DEPLOYMENT = "https://1234abcd.release-eq7.pages.dev"


@pytest.fixture(autouse=True)
def recorded_https_inputs(tmp_path_factory: pytest.TempPathFactory, monkeypatch: pytest.MonkeyPatch) -> None:
    # RecordingRunner exercises staging and command order without serving TLS.
    directory = tmp_path_factory.mktemp("recorded-release-https")
    (directory / HOSTNAME_FILE).write_text("release-fixture.example\n")
    for name in (CERTIFICATE_FILE, PRIVATE_KEY_FILE):
        (directory / name).write_text("opaque test input\n")
    monkeypatch.setenv(FIXTURE_TLS_DIR_ENV, str(directory))


@pytest.mark.parametrize("channel", [INSTALL.channel, *CONFIG.package.channels])
def test_exact_package_graph_uses_the_requested_channel_through_handoff(channel: str) -> None:
    runner = RecordingRunner(PROJECT_ROOT)
    graph = ReleaseGraph(Docker(runner), CONFIG, source_commit=SOURCE_COMMIT)
    graph.author_exact_package(
        package="/src/cache/target/packages/Capsem_9.9.9_amd64.deb",
        version="9.9.9",
        assets_manifest=f"{LAYOUT.assets}/{INSTALL.manifest_name}",
        candidate_base=f"{INSTALL.mount}/{LAYOUT.packages}",
        assets_dir=LAYOUT.assets,
        channel=channel,
        manifest_version=INSTALL.manifest_version,
        out_dir=LAYOUT.channel,
    )

    expected = f"{LAYOUT.channel}/assets/{channel}/{INSTALL.manifest_name}"
    record = runner.matching(r"assets channel record-binary")[0]
    assert f"--manifest-path {expected}" in record
    assert graph.handed_off == f"file://{INSTALL.mount}/{expected}"
    assert all(f"--channel {channel}" in command for command in runner.matching(r"channel build"))


def test_every_binary_authoring_path_builds_a_graph_before_recording_provenance() -> None:
    """Legacy runtime manifests cannot carry per-package source identity."""
    legacy = Path("legacy-manifest.json")
    graph = Path("dist/assets/stable/manifest.json")
    events: list[tuple[str, Path]] = []

    def build(source: Path) -> Path:
        events.append(("build", source))
        return graph

    def record(candidate: Path) -> None:
        events.append(("record", candidate))

    assert author_binary_graph(legacy, build=build, record=record) == graph
    assert events == [
        ("build", legacy),
        ("record", graph),
        ("build", graph),
    ]


def test_native_candidate_records_only_the_graph_and_rebuilds_catalogs(tmp_path: Path) -> None:
    """Every native adapter gets the graph-first ordering from one primitive."""
    commands: list[tuple[list[str], dict[str, str] | None]] = []

    def runner(command: list[str], *, env: dict[str, str] | None = None) -> None:
        commands.append((command, env))

    source = tmp_path / "legacy-manifest.json"
    dist = tmp_path / "dist"
    graph = dist / "assets" / "stable" / "manifest.json"
    result = author_native_candidate(
        source,
        runner=runner,
        admin=tmp_path / "capsem-admin",
        assets_dir=tmp_path / "assets",
        channel="stable",
        version="9.9.9",
        source_commit=SOURCE_COMMIT,
        artifacts=(tmp_path / "Capsem.deb", tmp_path / "capsem-sbom.spdx.json"),
        release_environment=CONFIG.environment.release_site.runtime(
            url="https://release.invalid/stable"
        ),
        asset_source_base="https://release.invalid/assets/{asset_version}",
        dist=dist,
        graph_manifest=graph,
        manifest_version="1.0.0",
    )

    assert result == graph
    assert [command[3] for command, _env in commands] == [
        "build",
        "record-binary",
        "build",
    ]
    first_build, record, second_build = (command for command, _env in commands)
    assert first_build[first_build.index("--manifest") + 1] == source.resolve().as_uri()
    assert record[record.index("--manifest-path") + 1] == str(graph)
    assert record[record.index("--source-commit") + 1] == str(SOURCE_COMMIT)
    assert second_build[second_build.index("--manifest") + 1] == graph.resolve().as_uri()
    assert all(
        env == {CONFIG.environment.release_site.url: "https://release.invalid/stable"}
        for _, env in commands
    )


VERSION = "9.9.9"
WORKSPACE = f"""\
[workspace]
members = ["crates/capsem"]

[workspace.package]
version = "{VERSION}"
"""

AUTHORITATIVE = f"{LAYOUT.channel}/{INSTALL.graph_manifest.format(channel=INSTALL.channel)}"


def _checkout(tmp_path: Path, *, dpkg_arch: str) -> Path:
    """A fake checkout carrying the real gate configuration.

    Copied rather than invented: a second configuration here could drift from
    the one the gate runs with, and then these tests would prove an ordering
    nobody executes.
    """
    (tmp_path / "Cargo.toml").write_text(WORKSPACE)
    for relative in (
        "config/gate.toml", "config/cache.toml",
        f"{CONFIG.imagebuild.source_config}/build.toml",
        CONFIG.platforms.linux.probe_inputs.dockerfile,
    ):
        destination = tmp_path / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(PROJECT_ROOT / relative, destination)
    packages = tmp_path / CONFIG.outputs.packages
    packages.mkdir(parents=True)
    (packages / f"Capsem_{VERSION}_{dpkg_arch}.deb").write_text("package bytes")
    return tmp_path


def _local_content(root: Path) -> RuntimeContent:
    """One internally consistent local cohort, separate from canonical paths."""
    config = gate_config.load(root)
    content = RuntimeContent.isolated(
        config,
        root / config.assets.test_root,
    )
    manifest = {
        "assets": {
            "current": "test",
            "releases": {
                "test": {"arches": {name: {} for name in config.architectures}},
            },
        },
    }
    payload = __import__("json").dumps(manifest).encode()
    content.assets.mkdir(parents=True)
    (content.assets / config.install.manifest_name).write_bytes(payload)
    materialize_required_artifacts(config, content.assets)
    return content


def _selected_content(root: Path) -> SelectedInstallContent:
    """Add the verified immutable transport required by a release cohort."""
    config = gate_config.load(root)
    content = _local_content(root)
    inputs = content.root / config.install.selected_inputs_dir
    inputs.mkdir()
    payload = inputs / "runtime-payload.bin"
    payload.write_bytes(b"selected runtime bytes")
    manifest = {
        "assets": {
            "current": "test",
            "releases": {
                "test": {"arches": {name: {} for name in config.architectures}},
            },
        },
        "payload": {"url": payload.as_uri()},
    }
    manifest_bytes = json.dumps(manifest).encode()
    (content.assets / config.install.manifest_name).write_bytes(manifest_bytes)
    (inputs / config.install.manifest_name).write_bytes(manifest_bytes)
    (inputs / config.package.release_inputs_name).write_text("{}\n")
    return SelectedInstallContent(content)


def test_local_content_fixture_tracks_the_config_owned_artifact_inventory(tmp_path: Path) -> None:
    root = _checkout(tmp_path, dpkg_arch=CONFIG.host_arch().dpkg)
    config = gate_config.load(root)
    content = _local_content(root)
    expected = {*config.artifacts.bootable, *config.assets.evidence_artifacts}

    for arch in config.architectures.values():
        assert {path.name for path in (content.assets / arch.name).iterdir()} == expected


@pytest.fixture
def gate(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> tuple[InstallGate, RecordingRunner]:
    """A gate on a fake checkout, whose every command is recorded, not run.

    The container answers "yes" to `test -f` so staging reaches the handoff,
    reports the expected versions, and comes up as a non-Linux host -- the
    macOS shape, which is where the local proof runs.
    """
    root = _macos_checkout(tmp_path, monkeypatch)
    runner = _recording(root)
    return (
        InstallGate(
            runner,
            content=LocalInstallContent(_local_content(root)),
            macos_glowup_report=str(root / "report.json"),
            source_commit=SOURCE_COMMIT,
        ),
        runner,
    )


def _macos_checkout(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A checkout on a macOS host with no colima, the local-proof shape."""
    monkeypatch.setattr("capsem_builder.gate.host.system", lambda: "Darwin")
    monkeypatch.setattr("shutil.which", lambda _name: None)
    # Image identity/materialization has its own focused contracts. These
    # tests own only the transaction order after that graph prerequisite has
    # produced an exact image.
    monkeypatch.setattr(
        "capsem_builder.gate.installimage.require_local_image",
        lambda _runner, _config: "sha256:" + "1" * 64,
    )
    return _checkout(tmp_path, dpkg_arch=CONFIG.host_arch().dpkg)


#: What a healthy postinst records: the channel it actually hydrated from.
#: Read back after `dpkg -i`, because `|| apt-get install -f -y` runs the
#: postinst again and a retry must not install from somewhere else.
HYDRATED = f"event=manifest_source source={INSTALL.file_url_scheme}{INSTALL.mount}/{AUTHORITATIVE}"


def _recording(root: Path, *, hydrated: str = HYDRATED) -> RecordingRunner:
    return RecordingRunner(
        root,
        replies={
            "dpkg-deb -f": VERSION,
            "dpkg-query": VERSION,
            "systemctl is-system-running": "running",
            "event=manifest_source": hydrated,
        },
    )


# ---------------------------------------------------------------------------
# The ordering defect
# ---------------------------------------------------------------------------


def test_the_manifest_handoff_is_written_before_the_package_is_installed(
    gate: tuple[InstallGate, RecordingRunner],
) -> None:
    """The whole defect, in one assertion.

    Written after `dpkg -i`, the request is never read: the postinst has
    already resolved its manifest and exited.
    """
    built, runner = gate
    built.run()

    runner.assert_order(
        r"install-manifest-request\.sh write",
        r"dpkg -i",
    )
    assert "SUDO_USER=capsem" in runner.matching(r"dpkg -i")[0]
    assert runner.ran(rf"--source-commit {SOURCE_COMMIT}")


def test_package_dependency_authority_is_verified_before_install(
    gate: tuple[InstallGate, RecordingRunner],
) -> None:
    built, runner = gate
    built.run()

    runner.assert_order(r"install-deb-runtime-dependencies\.py .*--verify-only", r"dpkg -i")


@pytest.mark.parametrize("https", [True, False])
def test_a_checkout_without_https_boots_the_package_and_skips_only_updates(
    gate: tuple[InstallGate, RecordingRunner], monkeypatch: pytest.MonkeyPatch, https: bool
) -> None:
    built, runner = gate
    if not https:
        monkeypatch.delenv(FIXTURE_TLS_DIR_ENV)

    def native_guest() -> list[str]:
        built._container.boots_a_guest = True
        return []

    monkeypatch.setattr(built._container, "runtime_options", native_guest)
    built.run()

    probe = r"release_installed_probe .*--manifest-url \"?file://"
    assert runner.ran(r"--skip-install") is not https
    assert runner.ran(probe) is not https
    if not https:
        runner.assert_order(r"dpkg -i", probe, r"local-release-glowup\.py")
        assert not runner.ran(FIXTURE_TLS_DIR_ENV)


def test_exact_transition_can_mount_the_private_preview_relay(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.delenv(FIXTURE_TLS_DIR_ENV)
    url = f"{PREVIEW_DEPLOYMENT}/qualification/test-fixture"
    runner = RecordingRunner(PROJECT_ROOT)
    container = InstallContainer(runner)
    with (
        tempfile.TemporaryDirectory(prefix=PREVIEW.temporary_prefix, dir=PREVIEW.temporary_root) as directory,
        socket.socket(socket.AF_UNIX) as listener,
    ):
        path = Path(directory).resolve() / PREVIEW.host_socket
        monkeypatch.delenv(PREVIEW.release_url, raising=False)
        monkeypatch.setenv(PREVIEW.release_socket, str(path))
        with pytest.raises(GateError, match=PREVIEW.release_url), transition_preview(INSTALL, PROJECT_ROOT):
            pytest.fail("a supplied socket still needs a selected publisher")
        monkeypatch.setenv(PREVIEW.release_url, url)
        listener.bind(str(path))
        path.chmod(0o600)
        with transition_preview(INSTALL, PROJECT_ROOT) as preview:
            fixture = container.select_release_fixture(preview=preview)
            assert isinstance(fixture, PreviewInstallFixture)
            mount, = fixture.mounts()
            assert (mount.source, mount.options) == (str(path), "ro")
            assert fixture.arguments() == ("--replay-preview", "--preview-url", url)
            assert container.release_fixture_environment()["HTTPS_PROXY"] == PREVIEW_PROXY
            assert container.release_fixture_environment()[CONFIG.environment.install_proof.installed] == "1"
            assert fixture.install_suite_environment()[PREVIEW.update_url] == (
                f"{PREVIEW_DEPLOYMENT}{PREVIEW.update_path}"
            )
            fixture.install(Docker(runner), container.name, INSTALL.guest_user.name)
            assert runner.ran(rf"docker exec -d .*staging_fixture_tunnel\.py relay .* --port {RELAY_PORT}")
        assert path.is_socket()
        assert container.select_release_fixture() is None


def test_exact_transition_can_own_and_reap_the_preview_relay(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv(PREVIEW.release_socket, raising=False)
    monkeypatch.setenv(PREVIEW.release_url, f"{PREVIEW_DEPLOYMENT}/qualification/test-fixture")
    with pytest.raises(RuntimeError, match="fixture consumer failed"), transition_preview(INSTALL, PROJECT_ROOT) as fixture:
        assert fixture is not None
        path = Path(fixture.socket.source)
        assert path.is_socket()
        assert path.stat().st_mode & 0o777 == 0o600
        assert path.parent.stat().st_mode & 0o777 == 0o700
        raise RuntimeError("fixture consumer failed")
    assert not path.parent.exists()


def test_preview_egress_shares_one_host_relay_and_cleans_it_up(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv(PREVIEW.release_socket, raising=False)
    monkeypatch.delenv(PREVIEW.install_socket, raising=False)
    monkeypatch.setenv(PREVIEW.release_url, f"{PREVIEW_DEPLOYMENT}/qualification/first")
    monkeypatch.setenv(PREVIEW.install_url, f"{PREVIEW_DEPLOYMENT}/qualification/second")

    with preview_egress(INSTALL) as environment:
        relay = Path(environment[PREVIEW.release_socket])
        assert environment[PREVIEW.install_socket] == str(relay)
        assert relay.is_socket()
        assert relay.parent.stat().st_mode & 0o777 == 0o700
        assert relay.stat().st_mode & 0o777 == 0o600

    assert not relay.parent.exists()


def test_installed_preview_refuses_a_mutable_alias(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv(PREVIEW.release_socket, raising=False)
    monkeypatch.setenv(PREVIEW.release_url, f"https://{PREVIEW_HOST}/qualification/test-fixture")
    with pytest.raises(GateError, match="requires an immutable Pages deployment"), preview_egress(INSTALL):
        pytest.fail("a mutable alias must not acquire a host relay")


def test_the_graph_exists_before_anything_points_at_it(
    gate: tuple[InstallGate, RecordingRunner],
) -> None:
    """Legacy assets become a graph before provenance mutates that graph.

    `record-binary` cannot stamp `source_commit` into the legacy runtime
    projection.  After stamping, the graph must be rendered again so its
    catalogs describe the exact package row rather than the pre-stamp graph.
    """
    built, runner = gate
    built.run()

    builds = runner.matching(r"assets channel build")
    assert len(builds) == 2
    record = runner.matching(r"assets channel record-binary")
    assert len(record) == 1
    positions = [
        runner.rendered.index(builds[0]),
        runner.rendered.index(record[0]),
        runner.rendered.index(builds[1]),
        runner.index_of(r"assets channel check"),
        runner.index_of(r"install-manifest-request\.sh write"),
    ]
    assert positions == sorted(positions)
    assert f"--manifest-path {AUTHORITATIVE}" in record[0]
    assert f"/{LAYOUT.assets}/{INSTALL.manifest_name}" in builds[0]
    assert f"/{AUTHORITATIVE}" in builds[1]


def test_the_admin_that_authors_the_graph_is_extracted_not_installed(
    gate: tuple[InstallGate, RecordingRunner],
) -> None:
    """The circle: the graph's author ships inside the package being installed.

    Extracting it uses the exact binary under test, and needs no install to
    have happened first.
    """
    built, runner = gate
    built.run()

    runner.assert_order(
        r"dpkg-deb --extract",
        r"assets channel build",
        r"dpkg -i",
    )
    # The installed path, not merely the substring: PREINSTALL_ADMIN ends in
    # the same `/usr/bin/capsem-admin`, so a naive search matches the fix.
    assert not runner.matching(r"(?:^|[\s'\"])/usr/bin/capsem-admin"), (
        "the installed admin cannot author a graph that must exist before the "
        "install; only the extracted copy can"
    )
    assert runner.matching(PREINSTALL_ADMIN)


def test_the_handoff_is_cleared_after_the_install(
    gate: tuple[InstallGate, RecordingRunner],
) -> None:
    """A request left behind is inherited by the next install in this checkout."""
    built, runner = gate
    built.run()

    runner.assert_order(r"dpkg -i", r"install-manifest-request\.sh clear")


def test_the_proofs_run_against_the_installed_package(
    gate: tuple[InstallGate, RecordingRunner],
) -> None:
    built, runner = gate
    built.run()

    runner.assert_order(
        r"dpkg -i",
        r"pytest tests/capsem_install/",
        r"local-release-glowup\.py",
    )


def test_the_local_channel_is_served_before_the_graph_is_built(
    gate: tuple[InstallGate, RecordingRunner],
) -> None:
    built, runner = gate
    built.run()

    runner.assert_order(
        r"serve-release-test-root\.py",
        rf"test -f {SERVE_READY_FILE}",
        r"assets channel build",
    )


# ---------------------------------------------------------------------------
# What the handoff may point at
# ---------------------------------------------------------------------------


def test_the_handoff_names_the_authoritative_graph(
    gate: tuple[InstallGate, RecordingRunner],
) -> None:
    built, runner = gate
    built.run()

    written = runner.matching(r"install-manifest-request\.sh write")
    assert len(written) == 1
    assert f"write /src/{AUTHORITATIVE}" in written[0]


def test_the_legacy_runtime_projection_is_refused(tmp_path: Path) -> None:
    """Pointing at `assets/manifest.json` produces a different silent failure.

    The install succeeds and carries the legacy v2 projection instead of the
    release graph, which reads as a working install right up until something
    asks the manifest a question only the graph can answer.
    """
    runner = RecordingRunner(tmp_path)
    graph = ReleaseGraph(Docker(runner), CONFIG, source_commit=SOURCE_COMMIT)

    with pytest.raises(GateError, match="not the legacy runtime projection"):
        graph.hand_off(f"{LAYOUT.assets}/manifest.json", channel=INSTALL.channel)

    assert not runner.ran(r"install-manifest-request"), (
        "the refusal must happen before anything is written"
    )


def test_a_handoff_target_that_does_not_exist_is_refused(tmp_path: Path) -> None:
    """`install-manifest-request.sh` would refuse this too -- and then the
    postinst finds no request at all and hydrates from the public channel,
    which is exactly the silent fallback being removed."""
    runner = RecordingRunner(tmp_path, failures=["test -f"])
    graph = ReleaseGraph(Docker(runner), CONFIG, source_commit=SOURCE_COMMIT)

    with pytest.raises(GateError, match="would find no request"):
        graph.hand_off(AUTHORITATIVE, channel=INSTALL.channel)


def test_clearing_a_handoff_that_was_never_written_does_nothing(tmp_path: Path) -> None:
    """Cleanup runs on the failure path, where the write may not have happened."""
    runner = RecordingRunner(tmp_path)

    ReleaseGraph(Docker(runner), CONFIG, source_commit=SOURCE_COMMIT).clear_handoff()

    assert not runner.ran(r"install-manifest-request")


# ---------------------------------------------------------------------------
# The release-lane shape
# ---------------------------------------------------------------------------


def test_a_release_lane_stages_verified_inputs_and_authors_the_exact_package_graph(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The selected runtime and the exact package become one offline install graph."""
    root = _macos_checkout(tmp_path, monkeypatch)
    runner = _recording(root)
    selected = _selected_content(root)
    content = selected.content

    InstallGate(
        runner,
        content=selected,
        macos_glowup_report=str(root / "report.json"),
        source_commit=SOURCE_COMMIT,
    ).run()

    assert runner.matching(r"cp -R .*assets/\.")
    assert not runner.ran(r"stage-release-test-inputs\.py")
    assert runner.ran(r"serve-release-test-root\.py")
    assert len(runner.matching(r"verify-release-inputs\.py")) == 2, (
        "the fetched graph and input report must be rehashed once on the host "
        "and again through the sealed container's read-only mount"
    )
    assert runner.ran(r"install-manifest-request\.sh write")
    assert runner.ran(r"assets channel build")
    assert runner.ran(r"assets channel record-binary")
    assert runner.ran(r"dpkg-deb --extract")
    assert runner.ran(r"dpkg -i")
    started = runner.matching(r"docker run -d")[0]
    assert f"-v {content.assets}:/src/{CONFIG.outputs.assets}:ro" in started
    assert f"-v {content.root}:{content.root}:ro" in started


def test_local_install_mounts_only_the_selected_content(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Docker never sees the mutable checkout selector that it can replace."""
    root = _macos_checkout(tmp_path, monkeypatch)
    content = _local_content(root)
    selected = content.assets
    canonical_assets = root / CONFIG.outputs.assets
    canonical_assets.parent.mkdir(parents=True, exist_ok=True)
    canonical_assets.symlink_to(selected.relative_to(canonical_assets.parent))
    runner = _recording(root)

    InstallGate(
        runner,
        content=LocalInstallContent(content),
        macos_glowup_report=str(root / "report.json"),
        source_commit=SOURCE_COMMIT,
    ).run()

    started = runner.matching(r"docker run -d")[0]
    assert f"-v {content.assets}:/src/{CONFIG.outputs.assets}:ro" in started
    assert f"-v {canonical_assets}:/src/{CONFIG.outputs.assets}:ro" not in started
    assert canonical_assets.is_symlink()
    assert canonical_assets.readlink() == selected.relative_to(canonical_assets.parent)


def test_local_install_without_selected_content_fails_before_docker(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    root = _macos_checkout(tmp_path, monkeypatch)
    runner = _recording(root)

    with pytest.raises(GateError, match="selected runtime content"):
        InstallGate(
            runner,
            macos_glowup_report=str(root / "report.json"),
            source_commit=SOURCE_COMMIT,
        ).run()

    assert not runner.ran(r"docker build")
    assert not runner.ran(r"docker run -d")


# ---------------------------------------------------------------------------
# Refusals
# ---------------------------------------------------------------------------


def test_a_missing_package_names_the_rail_that_builds_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The install gate proves the release-mode package the package rail made.
    Building a debug one here would prove bytes that can never be published."""
    monkeypatch.setattr("capsem_builder.gate.host.system", lambda: "Darwin")
    root = _checkout_without_package(tmp_path)

    with pytest.raises(GateError, match="just _cross-compile"):
        InstallGate(RecordingRunner(root), source_commit=SOURCE_COMMIT).run()


def _checkout_without_package(tmp_path: Path) -> Path:
    (tmp_path / "Cargo.toml").write_text(WORKSPACE)
    (tmp_path / "config").mkdir()
    (tmp_path / "config" / "gate.toml").write_text(
        (PROJECT_ROOT / "config" / "gate.toml").read_text(encoding="utf-8")
    )
    (tmp_path / "config" / "cache.toml").write_text(
        (PROJECT_ROOT / "config" / "cache.toml").read_text(encoding="utf-8")
    )
    return tmp_path


def test_a_package_from_another_version_is_refused(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A stale `cache/target/packages/` entry must not replace this checkout's candidate."""
    root = _macos_checkout(tmp_path, monkeypatch)
    runner = RecordingRunner(
        root,
        replies={"dpkg-deb -f": "1.2.3", "systemctl is-system-running": "running"},
    )

    with pytest.raises(GateError, match=f"declares version 1.2.3, but this checkout is {VERSION}"):
        InstallGate(
            runner,
            content=LocalInstallContent(_local_content(root)),
            source_commit=SOURCE_COMMIT,
        ).run()

    assert not runner.ran(r"dpkg -i"), "nothing may be installed after the refusal"


def test_dpkg_reporting_a_different_installed_version_fails(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    root = _macos_checkout(tmp_path, monkeypatch)
    runner = RecordingRunner(
        root,
        replies={
            "dpkg-deb -f": VERSION,
            "dpkg-query": "0.0.1",
            "systemctl is-system-running": "running",
        },
    )

    with pytest.raises(GateError, match=r"dpkg reports capsem 0.0.1 installed"):
        InstallGate(
            runner,
            content=LocalInstallContent(_local_content(root)),
            macos_glowup_report="report.json",
            source_commit=SOURCE_COMMIT,
        ).run()


def test_a_macos_run_without_its_glowup_report_fails(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Hosted macOS cannot repeat the nested Apple VZ guest boot, so the local
    report is the only evidence that half ran at all."""
    root = _macos_checkout(tmp_path, monkeypatch)

    with pytest.raises(GateError, match="requires the native glow-up report"):
        InstallGate(
            _recording(root),
            content=LocalInstallContent(_local_content(root)),
            source_commit=SOURCE_COMMIT,
        ).run()


def test_a_local_server_that_never_reports_ready_fails(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Continuing here would author the graph against an unserved root, and the
    handoff would name a URL nothing answers."""
    runner = RecordingRunner(tmp_path, failures=[f"test -f {SERVE_READY_FILE}"])
    proof = InstallProof(
        runner,
        CONFIG,
        source_commit=SOURCE_COMMIT,
        sleep=lambda _seconds: None,
    )

    with pytest.raises(GateError, match="never reported itself ready"):
        proof.stage_content(RuntimeContent.standalone(CONFIG))
        proof.start_local_server()


@pytest.mark.parametrize("diagnostics_fail", [False, True])
def test_the_container_is_torn_down_even_when_the_proof_fails(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, diagnostics_fail: bool
) -> None:
    """The shell used an EXIT trap; this is the same guarantee without `$?`.

    A leaked privileged systemd container holds its image, its volumes, and
    roughly six gigabytes until something else notices.
    """
    root = _macos_checkout(tmp_path, monkeypatch)
    runner = RecordingRunner(
        root,
        replies={"dpkg-deb -f": VERSION, "systemctl is-system-running": "running"},
        failures=["dpkg -i", *(["du "] if diagnostics_fail else [])],
    )

    with pytest.raises(GateError, match="dpkg -i"):
        InstallGate(
            runner,
            content=LocalInstallContent(_local_content(root)),
            macos_glowup_report="report.json",
            source_commit=SOURCE_COMMIT,
        ).run()

    # The first `docker rm -f` clears a predecessor before the container
    # starts; the teardown is the last one, and it is the one under test.
    assert runner.last_index_of(r"docker rm -f -v capsem-install-test") > runner.index_of(
        r"dpkg -i"
    )
    assert runner.ran(r"capsem-cache .* prune --apply")
    for command in INSTALL.failure_storage_commands:
        diagnostic = runner.index_of(re.escape(f"docker exec {INSTALL.container} {' '.join(command)}"))
        assert runner.index_of(r"dpkg -i") < diagnostic
        assert diagnostic < runner.last_index_of(r"docker rm -f -v capsem-install-test")


def test_a_host_that_boots_a_guest_runs_the_complete_glowup(tmp_path: Path) -> None:
    """`--skip-install` is what a host without a guest falls back to. Sending
    it where the guest works would silently drop half the proof."""
    runner = RecordingRunner(tmp_path)
    InstallProof(runner, CONFIG, source_commit=SOURCE_COMMIT).prove_glowup(
        "/src/x.deb",
        installed_updates=True,
        fixture_environment={FIXTURE_TLS_DIR_ENV: "/opt/capsem-release-fixture"},
    )

    assert runner.ran(r"local-release-glowup\.py")
    assert runner.ran(rf"--source-commit {SOURCE_COMMIT}")
    assert runner.ran(rf"{FIXTURE_TLS_DIR_ENV}=/opt/capsem-release-fixture")
    assert not runner.ran(r"--skip-install")


def test_native_install_glowup_forwards_exact_preview_inputs(tmp_path: Path) -> None:
    runner = RecordingRunner(tmp_path)
    url = "https://12345678.release-eq7.pages.dev/qualification/exact-package"
    InstallProof(runner, CONFIG, source_commit=SOURCE_COMMIT).prove_glowup(
        "/src/exact.deb",
        installed_updates=True,
        fixture_environment={"CAPSEM_RELEASE_AFTER_MANIFEST": "/staged/manifest.json"},
        preview_arguments=("--replay-preview", "--preview-url", url),
    )

    assert runner.ran(r"CAPSEM_RELEASE_AFTER_MANIFEST=/staged/manifest\.json")
    assert runner.ran(rf"--replay-preview --preview-url {re.escape(url)}")
    assert not runner.ran(FIXTURE_TLS_DIR_ENV)
    assert not runner.ran(r"--skip-install")


def test_glowup_writes_bounded_evidence_through_one_host_mount(
    gate: tuple[InstallGate, RecordingRunner],
) -> None:
    built, runner = gate
    built.run()

    evidence = runner.root / LAYOUT.glowup_evidence
    mounted = f"{evidence}:{INSTALL.mount}/{LAYOUT.glowup_evidence}:rw"
    assert evidence.is_dir()
    assert runner.ran(mounted)
    assert runner.ran(rf"--evidence-dir {LAYOUT.glowup_evidence}")
    assert not runner.ran(rf"{runner.root / LAYOUT.glowup}:[^ ]+:rw")


def test_a_host_without_a_guest_skips_only_the_install_half(tmp_path: Path) -> None:
    runner = RecordingRunner(tmp_path)
    InstallProof(runner, CONFIG, source_commit=SOURCE_COMMIT).prove_glowup(
        "/src/x.deb", installed_updates=False, fixture_environment={}
    )

    assert runner.ran(r"local-release-glowup\.py .*--skip-install")
    assert runner.ran(rf"--source-commit {SOURCE_COMMIT}")


def test_an_install_that_hydrated_from_elsewhere_is_refused(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The retry hazard, asserted as behaviour rather than as a comment.

    `dpkg -i "<deb>" || apt-get install -f -y` runs the postinst twice. The
    postinst used to drop the handoff on its way out of a failed first attempt,
    so the second one hydrated from the public channel -- and if it had
    succeeded, the gate would have qualified an install of something nobody
    handed it.
    """
    root = _macos_checkout(tmp_path, monkeypatch)
    runner = _recording(
        root,
        hydrated=(
            "event=manifest_source source=https://release.capsem.org/assets/stable/manifest.json"
        ),
    )

    with pytest.raises(GateError, match="a channel the gate did not hand it"):
        InstallGate(
            runner,
            content=LocalInstallContent(_local_content(root)),
            macos_glowup_report=str(root / "report.json"),
            source_commit=SOURCE_COMMIT,
        ).run()


def test_an_install_that_recorded_no_source_is_refused(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Silence is not proof. A postinst that recorded nothing leaves the gate
    unable to say which channel it qualified, which is the same hazard with the
    evidence missing instead of wrong."""
    root = _macos_checkout(tmp_path, monkeypatch)
    runner = _recording(root, hydrated="")

    with pytest.raises(GateError, match="recorded no manifest source"):
        InstallGate(
            runner,
            content=LocalInstallContent(_local_content(root)),
            macos_glowup_report=str(root / "report.json"),
            source_commit=SOURCE_COMMIT,
        ).run()


# ---------------------------------------------------------------------------
# The native macOS proof, handed over
# ---------------------------------------------------------------------------


def _cache_policy_at(root: Path, monkeypatch) -> None:
    """The report lives in a cache stage, resolved from the root's own policy."""
    monkeypatch.delenv("CAPSEM_CACHE_AUTHORITY", raising=False)
    (root / "config").mkdir(parents=True, exist_ok=True)
    shutil.copy2(PROJECT_ROOT / "config" / "cache.toml", root / "config" / "cache.toml")


def test_the_macos_report_is_found_where_the_tart_step_writes_it(tmp_path, monkeypatch) -> None:
    """A macOS host cannot boot a guest inside the Linux install container, so
    the native Tart proof stands in for it -- and the install rail refuses
    without that report.

    It read `CAPSEM_MACOS_NATIVE_GLOWUP_REPORT` and nothing set it. The path
    was declared in `[modules]` the whole time and the Tart step wrote exactly
    there, so a complete local gate always failed at the last step with
    "requires the native glow-up report from this module".
    """
    from capsem_builder.gate import cachelayout
    from capsem_builder.gate import config as gate_config
    from capsem_builder.gate.install import macos_report

    _cache_policy_at(tmp_path, monkeypatch)
    local = gate_config.load(PROJECT_ROOT).model_copy(update={"root": tmp_path})
    assert macos_report(local, environ={}) is None

    # With the report where the glow-up writes it and no variable, the rail finds it.
    fake = cachelayout.stage_path(local, "release-proofs") / local.modules.macos_glowup_report
    fake.parent.mkdir(parents=True)
    fake.write_text("{}", encoding="utf-8")
    assert macos_report(local, environ={}) == str(fake)


def test_a_release_lane_may_hand_the_report_over_by_variable(tmp_path) -> None:
    """CI produces it in another job, so the variable still wins."""
    from capsem_builder.gate import config as gate_config
    from capsem_builder.gate.install import macos_report

    config = gate_config.load(PROJECT_ROOT)
    handed = str(tmp_path / "elsewhere.json")

    assert macos_report(config, environ={config.modules.macos_report_variable: handed}) == handed


def test_neither_present_still_refuses(tmp_path, monkeypatch) -> None:
    """The refusal is right when the proof genuinely did not run."""
    from capsem_builder.gate import config as gate_config
    from capsem_builder.gate.install import macos_report

    _cache_policy_at(tmp_path, monkeypatch)
    config = gate_config.load(PROJECT_ROOT).model_copy(update={"root": tmp_path})

    assert macos_report(config, environ={}) is None


def test_a_suite_without_a_release_pairing_still_proves_updates_over_https(monkeypatch: pytest.MonkeyPatch) -> None:
    """main has a published update fixture and no release to replay. A pairing
    that is only partly named is a mistake, and is refused."""
    names = CONFIG.modules.release_pairing.variables
    for name in names:
        monkeypatch.delenv(name, raising=False)
    assert suite_pairing_inputs(CONFIG) == ((), {})
    monkeypatch.setenv(names[0], "nightly")
    with pytest.raises(GateError, match=names[1]):
        suite_pairing_inputs(CONFIG)
