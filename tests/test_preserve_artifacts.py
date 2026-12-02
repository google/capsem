"""Tests for helpers.service.preserve_tmp_dir_on_failure.

Guards the artifact-capture filter rules. Previously the helper copied
everything in a tmp_dir on test failure; rootfs.img files and other
multi-GB blobs filled up the dev machine's disk (100% on /System/Volumes/Data).
These tests pin the skip list, the per-file size cap, and the rotation
so a future "helpful" loosening that reintroduces the bloat surfaces
in CI rather than on the next `just test` run.
"""

import time
from pathlib import Path

import pytest

# Import the module under test. Fixture below resets the module-level
# FAILED_NODEIDS / ARTIFACTS_ROOT state that the helper reads from
# the root conftest.
from tests.helpers import service as svc_mod


@pytest.fixture
def artifact_env(tmp_path, monkeypatch, request):
    """Point ARTIFACTS_ROOT at tmp_path and seed a single failed nodeid."""
    monkeypatch.setattr(svc_mod.failures, "ARTIFACTS_ROOT", tmp_path / "test-artifacts")
    # The skip rules are the subject here, so the ambient escape hatches that
    # override them must not leak in from whoever launched the run.
    monkeypatch.delenv("CAPSEM_TEST_PRESERVE_ALWAYS", raising=False)
    monkeypatch.delenv("CAPSEM_TEST_ARTIFACTS_ROOT", raising=False)
    # Replace, don't mutate -- other tests may run in the same process.
    monkeypatch.setattr(svc_mod.failures, "FAILED_NODEIDS", [request.node.nodeid])
    return tmp_path / "test-artifacts"


def _seed_tmp_dir(root: Path) -> Path:
    """Seed a tmp_dir mimicking what ServiceInstance produces."""
    tmp = root / "capsem-test-fixture"
    (tmp / "sessions" / "v1").mkdir(parents=True)
    (tmp / "logs").mkdir()
    # Files the helper SHOULD preserve.
    (tmp / "service.log").write_text("service logs\n")
    (tmp / "logs" / "gateway.log").write_text("gateway logs\n")
    (tmp / "sessions" / "v1" / "session.db").write_bytes(b"\x00" * 1024)
    (tmp / "sessions" / "v1" / "process.log").write_text("process logs\n")
    # Files the helper SHOULD skip.
    (tmp / "sessions" / "v1" / "rootfs.img").write_bytes(
        b"\x00" * (1024 * 1024)
    )  # 1 MB
    (tmp / "sessions" / "v1" / "huge_blob.bin").write_bytes(
        b"\x00" * (svc_mod.ARTIFACT_MAX_FILE_BYTES + 1)
    )
    return tmp


def _copied_files(archive_root: Path) -> set[str]:
    """Return the set of file paths (relative) under the archive_root."""
    if not archive_root.exists():
        return set()
    return {
        str(p.relative_to(archive_root)) for p in archive_root.rglob("*") if p.is_file()
    }


def test_failure_artifact_limits_come_from_cache_policy() -> None:
    from capsem_builder.cache.config import load_paths

    paths = load_paths(svc_mod.PROJECT_ROOT)
    assert paths.policy.control is not None
    debug = paths.policy.control.failure_artifacts
    assert paths.stage(debug.stage) == svc_mod.failures.ARTIFACTS_ROOT
    assert debug == svc_mod._DEBUG_ARTIFACT_POLICY
    assert debug.maximum_file_bytes == svc_mod.ARTIFACT_MAX_FILE_BYTES


def test_make_capsem_tmp_dir_honors_configured_parent(tmp_path, monkeypatch):
    parent = tmp_path / "configured-tmp"
    monkeypatch.setenv("CAPSEM_TEST_TMPDIR", str(parent))

    created = svc_mod.make_capsem_tmp_dir("capsem-test-")

    assert created.parent == parent
    assert created.name.startswith("capsem-test-")


def test_linux_default_tmp_parent_is_disk_backed(monkeypatch):
    monkeypatch.delenv("CAPSEM_TEST_TMPDIR", raising=False)
    monkeypatch.setattr(svc_mod.sys, "platform", "linux")

    assert svc_mod.capsem_test_tmp_parent() == svc_mod.LINUX_TEST_TMP_PARENT


def test_rootfs_img_is_skipped(artifact_env, tmp_path):
    src = _seed_tmp_dir(tmp_path)
    svc_mod.preserve_tmp_dir_on_failure(src)

    copied = _copied_files(artifact_env)
    # Should NOT contain any rootfs.img.
    rootfs_copies = [p for p in copied if p.endswith("rootfs.img")]
    assert not rootfs_copies, f"rootfs.img must never be archived; got: {rootfs_copies}"


def test_oversize_files_are_skipped(artifact_env, tmp_path):
    src = _seed_tmp_dir(tmp_path)
    svc_mod.preserve_tmp_dir_on_failure(src)

    copied = _copied_files(artifact_env)
    huge_copies = [p for p in copied if p.endswith("huge_blob.bin")]
    assert not huge_copies, (
        f"files > ARTIFACT_MAX_FILE_BYTES must be skipped; got: {huge_copies}"
    )


def test_logs_and_session_db_are_preserved(artifact_env, tmp_path):
    src = _seed_tmp_dir(tmp_path)
    svc_mod.preserve_tmp_dir_on_failure(src)

    copied = _copied_files(artifact_env)
    # Should include logs and small session.db.
    expected = {
        "service.log",
        "logs/gateway.log",
        "sessions/v1/session.db",
        "sessions/v1/process.log",
    }
    for rel in expected:
        assert any(p.endswith(rel) for p in copied), (
            f"{rel} missing from archive (copied: {sorted(copied)})"
        )


def test_configured_artifact_root_overrides_source_tree(
    artifact_env, tmp_path, monkeypatch
):
    configured = tmp_path / "installed-winterfell-evidence"
    monkeypatch.setenv("CAPSEM_TEST_ARTIFACTS_ROOT", str(configured))
    src = _seed_tmp_dir(tmp_path)

    svc_mod.preserve_tmp_dir_on_failure(src)

    copied = _copied_files(configured)
    assert any(path.endswith("service.log") for path in copied)
    assert not artifact_env.exists()


@pytest.fixture
def mocked_service_client(monkeypatch):
    """Retain the real deletion callback while replacing the gateway transport."""
    monkeypatch.setattr(svc_mod.OperatorServiceClient, "_ready_connection", lambda _self: ("fixture", 1))
    service = svc_mod.ServiceInstance()
    try:
        client = service.client()
        monkeypatch.setattr(
            client._transport,
            "request",
            lambda *_args, **_kwargs: (200, {}, b'{"success":true}'),
        )
        yield service, client
    finally:
        service.stop()


def test_service_client_preserves_failure_evidence_before_delete(mocked_service_client, monkeypatch):
    """A cleanup DELETE in an exception handler must not erase the evidence
    before the test harness can archive it.

    Production DELETE remains a real destructive operation. The test-only
    client callback captures the isolated test home exactly once while the
    original assertion is still propagating.
    """
    preserved = []

    def _record_preserve(path, *, force=False):
        preserved.append((Path(path), force))

    monkeypatch.setattr(svc_mod, "preserve_tmp_dir_on_failure", _record_preserve)
    service, client = mocked_service_client

    try:
        raise AssertionError("original test failure")
    except AssertionError:
        client.delete("/vms/first/delete")
        client.delete("/vms/second/delete")

    assert preserved == [(service.home_dir, True)]

    # Passing-test cleanup must not create failure artifacts.
    client.delete("/vms/third/delete")
    assert preserved == [(service.home_dir, True)]


def test_service_client_preserves_explicit_diagnostic_evidence_before_delete(
    mocked_service_client, monkeypatch
):
    """Forced diagnostic capture must run before a successful VM DELETE.

    Waiting for service teardown is too late: the VM session containing
    process.log and serial.log has already been removed by then.
    """
    preserved = []

    def _record_preserve(path, *, force=False):
        preserved.append((Path(path), force))

    monkeypatch.setenv("CAPSEM_TEST_PRESERVE_ALWAYS", "1")
    monkeypatch.setattr(svc_mod, "preserve_tmp_dir_on_failure", _record_preserve)
    service, client = mocked_service_client

    client.delete("/vms/first/delete")
    client.delete("/vms/second/delete")

    assert preserved == [(service.home_dir, True)]


def test_no_op_when_no_failures(artifact_env, tmp_path, monkeypatch):
    # Override artifact_env's FAILED_NODEIDS to be empty.
    monkeypatch.setattr(svc_mod.failures, "FAILED_NODEIDS", [])
    src = _seed_tmp_dir(tmp_path)
    svc_mod.preserve_tmp_dir_on_failure(src)
    assert not artifact_env.exists(), (
        "ARTIFACTS_ROOT should not be created when no tests failed"
    )


def test_forced_preserve_uses_current_test_not_prior_worker_failure(
    artifact_env, tmp_path, monkeypatch
):
    src = _seed_tmp_dir(tmp_path)
    monkeypatch.setattr(
        svc_mod.failures, "FAILED_NODEIDS", ["tests/fake/test_x.py::test_thing"]
    )
    monkeypatch.setenv(
        "PYTEST_CURRENT_TEST",
        "tests/ironbank/test_doctor_ledger.py::test_doctor_timeout (call)",
    )

    svc_mod.preserve_tmp_dir_on_failure(src, force=True)

    archives = [path.name for path in artifact_env.iterdir() if path.is_dir()]
    assert len(archives) == 1
    assert "tests_ironbank_test_doctor_ledger.py__test_doctor_timeout" in archives[0]
    assert "tests_fake_test_x.py__test_thing" not in archives[0]


def test_prior_worker_failure_does_not_archive_later_passing_test(
    artifact_env, tmp_path, monkeypatch
):
    src = _seed_tmp_dir(tmp_path)
    monkeypatch.setattr(
        svc_mod.failures, "FAILED_NODEIDS", ["tests/fake/test_x.py::test_thing"]
    )
    monkeypatch.setenv(
        "PYTEST_CURRENT_TEST", "tests/ironbank/test_later.py::test_passes (teardown)"
    )

    svc_mod.preserve_tmp_dir_on_failure(src)

    assert not artifact_env.exists()


def test_session_archive_uses_prior_worker_failure_after_later_pass(
    artifact_env, tmp_path, monkeypatch
):
    src = _seed_tmp_dir(tmp_path)
    failed = "tests/capsem-mcp/test_errors.py::test_two_vms_isolated"
    monkeypatch.setattr(svc_mod.failures, "FAILED_NODEIDS", [failed])
    monkeypatch.setenv(
        "PYTEST_CURRENT_TEST",
        "tests/capsem-mcp/test_tools.py::test_later_pass (teardown)",
    )

    svc_mod.preserve_tmp_dir_on_failure(src, any_worker_failure=True)

    archives = [path.name for path in artifact_env.iterdir() if path.is_dir()]
    assert len(archives) == 1
    assert "tests_capsem-mcp_test_errors.py__test_two_vms_isolated" in archives[0]
    assert "test_later_pass" not in archives[0]


def test_preserve_survives_concurrent_unlink(artifact_env, tmp_path, monkeypatch):
    """Regression: under test teardown, capsem-process may still be alive
    and deleting files while preserve walks the tree. A file listed by
    os.walk but unlinked before copy2 runs must NOT cause its whole
    parent subdir to vanish. Previously, shutil.copytree's error
    accumulation combined with an ignore filter could leave sessions/
    and persistent/ empty in the archive."""
    src = _seed_tmp_dir(tmp_path)
    # Point a new skip path at a file that exists during os.walk but
    # will be unlinked before the copy phase reaches it. Emulate by
    # monkeypatching shutil.copy2 to unlink the source before copying.
    import shutil

    original_copy2 = shutil.copy2
    poison_target = src / "sessions" / "v1" / "poison.log"
    poison_target.write_text("will vanish")

    def _racing_copy2(s, d, *args, **kwargs):
        # Simulate: a sibling is deleted just before this copy runs.
        if poison_target.exists():
            poison_target.unlink()
        return original_copy2(s, d, *args, **kwargs)

    monkeypatch.setattr(shutil, "copy2", _racing_copy2)
    svc_mod.preserve_tmp_dir_on_failure(src)

    copied = _copied_files(artifact_env)
    # Critical logs must still be archived despite the racing unlink.
    must_exist = {
        "service.log",
        "logs/gateway.log",
        "sessions/v1/session.db",
        "sessions/v1/process.log",
    }
    for rel in must_exist:
        assert any(p.endswith(rel) for p in copied), (
            f"{rel} must survive concurrent unlink; archive: {sorted(copied)}"
        )


def test_preserve_logs_survive_oversize_sibling(artifact_env, tmp_path):
    """Regression: a >25 MB file (checkpoint.vzsave, rootfs.img) sitting
    next to process.log and serial.log must not prevent those log files
    from being archived. Guards against the copytree/ignore fragility
    that left persistent/<vm>/ empty in real failure runs."""
    src = _seed_tmp_dir(tmp_path)
    # Add more files in persistent/<vm>/ layout to match the real failure.
    vmdir = src / "persistent" / "vm-abc"
    vmdir.mkdir(parents=True)
    (vmdir / "process.log").write_text("persistent process logs\n")
    (vmdir / "serial.log").write_text("persistent serial logs\n")
    (vmdir / "session.db").write_bytes(b"\x00" * 512)
    # The smoking gun: a 30 MB file named checkpoint.vzsave.
    (vmdir / "checkpoint.vzsave").write_bytes(b"\x00" * (30 * 1024 * 1024))

    svc_mod.preserve_tmp_dir_on_failure(src)
    copied = _copied_files(artifact_env)
    must_exist = {
        "persistent/vm-abc/process.log",
        "persistent/vm-abc/serial.log",
        "persistent/vm-abc/session.db",
    }
    for rel in must_exist:
        assert any(p.endswith(rel) for p in copied), (
            f"{rel} missing from archive despite oversize sibling; got: {sorted(copied)}"
        )
    # The oversize sibling must NOT be in the archive.
    assert not any(p.endswith("checkpoint.vzsave") for p in copied)


def test_rotation_keeps_only_most_recent_n(artifact_env, tmp_path, monkeypatch):
    # Shrink the cap for a fast test.
    monkeypatch.setattr(svc_mod, "_DEBUG_ARTIFACT_POLICY", svc_mod._DEBUG_ARTIFACT_POLICY.model_copy(
        update={"maximum_count": 3, "minimum_count": 1}
    ))

    # Seed 5 pre-existing failure dirs with timestamps.
    artifact_env.mkdir(parents=True)
    for i, stamp in enumerate(
        [
            "20260101-000001-gw0-fail-1",
            "20260101-000002-gw0-fail-2",
            "20260101-000003-gw0-fail-3",
            "20260101-000004-gw0-fail-4",
            "20260101-000005-gw0-fail-5",
        ]
    ):
        (artifact_env / stamp).mkdir()
        (artifact_env / stamp / "marker").write_text(str(i))

    # Trigger a preserve, which runs rotation.
    src = _seed_tmp_dir(tmp_path)
    svc_mod.preserve_tmp_dir_on_failure(src)

    remaining = sorted(p.name for p in artifact_env.iterdir() if p.is_dir())
    # We pass cap=3, add 1 new dir -> expect the 3 newest to survive.
    # Newest: the freshly-preserved one + two of the pre-seeded "fail-4", "fail-5".
    assert len(remaining) == 3, f"expected 3 dirs after rotation, got {remaining}"
    assert "20260101-000001-gw0-fail-1" not in remaining
    assert "20260101-000002-gw0-fail-2" not in remaining
    assert "20260101-000005-gw0-fail-5" in remaining
    assert "20260101-000004-gw0-fail-4" in remaining


def test_rotation_size_budget_never_discards_minimum_recent_failures(tmp_path):
    root = tmp_path / "test-artifacts"
    root.mkdir()
    for index in range(4):
        failure = root / f"20260101-00000{index}-failure"
        failure.mkdir()
        (failure / "evidence.log").write_bytes(b"x" * 32)

    svc_mod.rotate_failure_evidence(
        root,
        svc_mod._DEBUG_ARTIFACT_POLICY.model_copy(update={
            "maximum_count": 10, "minimum_count": 2, "maximum_age_hours": 1000000, "maximum_bytes": 1,
        }),
        now=time.time(),
    )

    remaining = sorted(path.name for path in root.iterdir())
    assert remaining == [
        "20260101-000002-failure",
        "20260101-000003-failure",
    ]


def test_preserve_works_when_conftest_names_another_suite(artifact_env, tmp_path, monkeypatch):
    """`conftest` is not a unique module name.

    Every suite with its own conftest.py (capsem-e2e, capsem-cli, capsem-service,
    capsem-gateway, ...) shadows it, and the helper that imported the registry
    from `conftest` silently preserved nothing there -- which is why a
    concurrency failure in the e2e suite left no service or VM logs behind.
    """
    import sys
    import types

    monkeypatch.setitem(sys.modules, "conftest", types.ModuleType("conftest"))
    tmp = _seed_tmp_dir(tmp_path)
    svc_mod.preserve_tmp_dir_on_failure(tmp, force=True)
    assert list(artifact_env.rglob("service.log")), "a suite's own conftest must not disable evidence"


def test_a_failure_preserves_live_service_homes_before_teardown(artifact_env, tmp_path, monkeypatch):
    """Evidence must be taken when a test fails, not at session teardown.

    A module-scoped VM fixture deletes its VM -- and with it process.log,
    serial.log and session.db -- before the session-scoped service preserves
    its home, so a failing exec left only the service log behind.
    """
    home = _seed_tmp_dir(tmp_path)
    monkeypatch.setattr(svc_mod.failures, "LIVE_HOMES", {home})
    monkeypatch.setattr(svc_mod.failures, "FAILED_NODEIDS", [])

    svc_mod.record_failure("tests/x.py::test_y")

    assert svc_mod.failures.FAILED_NODEIDS == ["tests/x.py::test_y"]
    assert list(artifact_env.rglob("process.log")), "the live VM's own log is kept at failure time"
