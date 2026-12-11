"""VM components reuse exact input-keyed object receipts."""

import json
import os
from pathlib import Path
from types import SimpleNamespace
from typing import cast
from unittest.mock import patch

import pytest
from capsem_builder.cache.config import load_policy
from capsem_builder.cache.objects import ObjectRef, object_path
from capsem_builder.cache.paths import CachePaths
from capsem_builder.image.componentcache import (
    build_identity,
    input_digest,
    restore,
    source_digest,
    store,
)
from capsem_builder.image.componentcache import (
    current as component_current,
)
from capsem_builder.image.config import load_guest_config
from capsem_builder.image.guestbinarycache import current as guest_current
from capsem_builder.image.guestbinarycache import identity as guest_identity
from capsem_builder.image.guestbinarycache import materialize
from capsem_builder.image.models import BuildConfig

ROOT = Path(__file__).resolve().parents[3]
ELF_HEADER = b"\x7fELF\x02\x01\x01" + bytes(57)


def test_guest_binary_identity_names_only_its_output_inputs() -> None:
    roots = set(
        load_guest_config(ROOT / "config/docker/image").build.guest_rust_builder.source_roots
    )

    assert roots == {
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        # Cargo resolves the workspace's patched vte path during guest builds;
        # the guest builder copies these sources for offline dependency fetch.
        "third_party/rust",
        "crates/capsem-agent",
        "crates/capsem-api",
        "crates/capsem-bench",
        "crates/capsem-config",
        "crates/capsem-crypto",
        "crates/capsem-foundation",
        "crates/capsem-guard",
        "crates/capsem-proto",
        "sdk/rust",
        "build_system/builder/image/docker.py",
        "build_system/builder/image/guestbinarycache.py",
    }


def repository(tmp_path: Path) -> Path:
    config = tmp_path / "config"
    config.mkdir()
    policy = (
        (ROOT / "config/cache.toml")
        .read_text(encoding="utf-8")
        .replace(
            'authority_environment = "CAPSEM_CACHE_AUTHORITY"',
            'authority_environment = "CAPSEM_TEST_CACHE_AUTHORITY"',
        )
    )
    config.joinpath("cache.toml").write_text(policy, encoding="utf-8")
    return tmp_path


def test_component_receipt_restores_hardlinked_outputs(tmp_path: Path) -> None:
    repo = repository(tmp_path)
    output = repo / "cache/target/first"
    output.mkdir(parents=True)
    (output / "vmlinuz").write_bytes(b"kernel")
    (output / "initrd.img").write_bytes(b"initrd")
    identity = input_digest({"arch": "x86_64", "source": "one"})
    store(repo, "kernel", identity, output, ("vmlinuz", "initrd.img"))

    restored = repo / "cache/target/second"
    files = restore(repo, "kernel", identity, restored)

    assert files is not None
    assert (restored / "vmlinuz").read_bytes() == b"kernel"
    assert (restored / "initrd.img").read_bytes() == b"initrd"
    assert (restored / "vmlinuz").stat().st_ino == (output / "vmlinuz").stat().st_ino
    assert (restored / "initrd.img").stat().st_ino == (output / "initrd.img").stat().st_ino


def test_component_restores_through_a_shared_asset_lane_symlink(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    authority_root = tmp_path / "authority"
    prefix_root = tmp_path / "prefix"
    authority_root.mkdir()
    prefix_root.mkdir()
    authority = repository(authority_root)
    prefix = repository(prefix_root)
    monkeypatch.setenv(load_policy(prefix).authority_environment, str(authority))

    policy = load_policy(authority)
    generation = (
        CachePaths(repository_root=authority, policy=policy).stage("assets")
        / policy.stages["assets"].entry_root
        / "current"
    )
    first = generation / "first/build-arm64/arm64"
    first.mkdir(parents=True)
    first.joinpath("vmlinuz").write_bytes(b"kernel")
    first.joinpath("initrd.img").write_bytes(b"initrd")
    first_link = prefix / "cache/target/tests/first/build-arm64"
    first_link.parent.mkdir(parents=True)
    first_link.symlink_to(first.parent, target_is_directory=True)
    identity = input_digest({"arch": "arm64", "source": "one"})
    store(prefix, "kernel", identity, first_link / "arm64", ("vmlinuz", "initrd.img"))

    second = generation / "second/build-arm64"
    second.mkdir(parents=True)
    second_link = prefix / "cache/target/tests/second/build-arm64"
    second_link.parent.mkdir(parents=True)
    second_link.symlink_to(second, target_is_directory=True)

    restored = restore(prefix, "kernel", identity, second_link / "arm64")

    assert restored is not None
    assert second.joinpath("arm64/vmlinuz").read_bytes() == b"kernel"
    assert second.joinpath("arm64/initrd.img").read_bytes() == b"initrd"


def test_changed_component_input_is_a_clean_miss(tmp_path: Path) -> None:
    repo = repository(tmp_path)

    assert restore(repo, "rootfs", input_digest({"source": "new"}), tmp_path / "out") is None


@pytest.mark.parametrize("linked", [False, True])
def test_outputs_outside_cache_authority_cannot_publish_receipts(tmp_path, linked):
    repo = repository(tmp_path)
    outside = repo / "fixture-output"
    outside.mkdir()
    (outside / "agent").write_bytes(b"mock binary")
    output = outside
    if linked:
        output = repo / "cache/target/escape"
        output.parent.mkdir(parents=True)
        output.symlink_to(outside, target_is_directory=True)
    generation = input_digest({"source": "actual source, mocked compiler"})

    store(repo, "guest-binaries", generation, output, ("agent",))

    assert not (repo / "cache/objects").exists(), (
        "A mocked producer using real repository inputs must not publish its "
        "temporary outputs into the shared component cache. Publication needs "
        "the same resolved output containment check as restore/current."
    )
    assert restore(repo, "guest-binaries", generation, repo / "cache/target/real") is None


def test_component_receipt_recognizes_only_exact_current_outputs(tmp_path: Path) -> None:
    repo = repository(tmp_path)
    output = repo / "cache/target/current"
    output.mkdir(parents=True)
    payload = output / "agent"
    payload.write_bytes(b"current")
    identity = input_digest({"source": "one"})
    store(repo, "guest-binaries", identity, output, (payload.name,))

    assert component_current(repo, "guest-binaries", identity, output) == (payload,)

    replacement = output / ".replacement"
    replacement.write_bytes(b"changed")
    replacement.replace(payload)
    assert component_current(repo, "guest-binaries", identity, output) is None

    assert restore(repo, "guest-binaries", identity, output) == (payload,)
    payload.chmod(0o600)
    assert component_current(repo, "guest-binaries", identity, output) is None


def test_build_identity_ignores_commit_and_runtime_labels() -> None:
    stable = {
        "arch": "x86_64",
        "template": "kernel",
        "docker_platform": "linux/amd64",
        "dockerfile": {"digest": "one"},
        "build_context": {"hash": "two"},
        "dependency_image": {"id": "three"},
    }

    first = build_identity({**stable, "git_revision": "old", "runtime": "docker"})
    second = build_identity({**stable, "git_revision": "new", "runtime": "colima"})

    assert first == second


def test_source_digest_changes_with_source_bytes_and_names(tmp_path: Path) -> None:
    source = tmp_path / "crates/agent"
    source.mkdir(parents=True)
    rust = source / "main.rs"
    rust.write_text("fn old() {}", encoding="utf-8")
    first = source_digest(tmp_path, ("crates",))

    rust.write_text("fn new() {}", encoding="utf-8")
    second = source_digest(tmp_path, ("crates",))
    rust.rename(source / "lib.rs")
    third = source_digest(tmp_path, ("crates",))

    assert len({first, second, third}) == 3


def test_source_digest_ignores_checkout_mtime_refresh(tmp_path: Path) -> None:
    source = tmp_path / "crates/agent/main.rs"
    source.parent.mkdir(parents=True)
    source.write_text("fn main() {}", encoding="utf-8")
    before = source_digest(tmp_path, ("crates/agent",))

    os.utime(source, (4_000_000_000, 4_000_000_000))

    assert source_digest(tmp_path, ("crates/agent",)) == before


def test_source_digest_ignores_undeclared_crates(tmp_path: Path) -> None:
    agent = tmp_path / "crates/agent"
    agent.mkdir(parents=True)
    agent.joinpath("main.rs").write_text("fn main() {}", encoding="utf-8")
    first = source_digest(tmp_path, ("crates/agent",))

    admin = tmp_path / "crates/admin"
    admin.mkdir()
    admin.joinpath("main.rs").write_text("fn unrelated() {}", encoding="utf-8")

    assert source_digest(tmp_path, ("crates/agent",)) == first


def test_guest_binary_generation_is_compiled_once_across_repository_prefixes(
    tmp_path: Path,
) -> None:
    repo = repository(tmp_path)
    source = repo / "guest-input"
    source.write_text("source", encoding="utf-8")
    prefix_root = tmp_path / "prefix"
    prefix_root.mkdir()
    prefix = repository(prefix_root)
    prefix.joinpath("guest-input").write_text("source", encoding="utf-8")
    prefix.joinpath("cache").mkdir()
    prefix.joinpath("cache/objects").symlink_to(repo / "cache/objects", target_is_directory=True)
    build = cast(
        BuildConfig,
        SimpleNamespace(guest_rust_builder=SimpleNamespace(source_roots=("guest-input",))),
    )
    names = ("capsem-agent", "capsem-bench")
    calls = 0

    def compile_binaries(_build, _arch, _repo, output):
        nonlocal calls
        calls += 1
        output.mkdir(parents=True, exist_ok=True)
        binaries = tuple(output / name for name in names)
        for binary in binaries:
            binary.write_bytes(ELF_HEADER + binary.name.encode())
            binary.chmod(0o555)
        return list(binaries)

    with patch(
        "capsem_builder.image.guestbinarycache.guestbuilder.image_tag",
        return_value="sealed-builder:one",
    ):
        first = materialize(
            build, "x86_64", repo, repo / "cache/target/rootfs", names, compile_binaries
        )
        second = materialize(
            build,
            "x86_64",
            prefix,
            prefix / "cache/target/initrd",
            names,
            compile_binaries,
        )
        os.utime(prefix / "guest-input", (4_000_000_000, 4_000_000_000))
        assert guest_current(
            build,
            "x86_64",
            prefix,
            prefix / "cache/target/initrd",
            names,
        )

    assert calls == 1
    assert [path.read_bytes() for path in first] == [path.read_bytes() for path in second]
    assert all(path.stat().st_mode & 0o777 == 0o555 for path in second)


def test_guest_binary_generation_is_shared_with_a_linked_worktree(tmp_path: Path, monkeypatch) -> None:
    """A linked worktree builds into its own `cache/target` under the main
    checkout's object authority. Its outputs belong to a checkout, not to a
    fixture, so they publish, restore and read as current -- otherwise every
    gate run in a worktree recompiled every guest agent in Docker."""
    main, worktree = tmp_path / "main", tmp_path / "worktree"
    for checkout in (main, worktree):
        checkout.mkdir()
        repository(checkout).joinpath("guest-input").write_text("source", encoding="utf-8")
    monkeypatch.setenv("CAPSEM_TEST_CACHE_AUTHORITY", str(main))
    build = cast(
        BuildConfig,
        SimpleNamespace(guest_rust_builder=SimpleNamespace(source_roots=("guest-input",))),
    )
    names = ("capsem-agent",)
    staged = worktree / "cache/target/initrd"
    calls = 0

    def compile_binaries(_build, _arch, _repo, output):
        nonlocal calls
        calls += 1
        output.mkdir(parents=True, exist_ok=True)
        binary = output / names[0]
        binary.write_bytes(ELF_HEADER)
        binary.chmod(0o555)
        return [binary]

    with patch(
        "capsem_builder.image.guestbinarycache.guestbuilder.image_tag",
        return_value="sealed-builder:one",
    ):
        materialize(build, "x86_64", worktree, staged, names, compile_binaries)
        assert guest_current(build, "x86_64", worktree, staged, names), "a worktree's own build is current"
        materialize(build, "x86_64", main, main / "cache/target/rootfs", names, compile_binaries)
        for binary in staged.iterdir():
            binary.unlink()
        materialize(build, "x86_64", worktree, staged, names, compile_binaries)
        fixture = worktree / "fixture-output"
        fixture.mkdir()
        (fixture / names[0]).write_bytes(ELF_HEADER)
        assert not guest_current(build, "x86_64", worktree, fixture, names)
        generation = guest_identity(build, "x86_64", worktree, names)

    assert calls == 1, "the worktree published, and both checkouts restored, one generation"
    assert not (worktree / "cache/objects").exists()
    assert store(worktree, "guest-binaries", generation, fixture, names) is None, (
        "output outside a checkout's cache tree is still a fixture's, and must not publish"
    )


@pytest.mark.parametrize(
    "payload,mode",
    [
        (b"mock binary", 0o555),
        (b"\x7fELF\x02\x01\x01", 0o555),
        (ELF_HEADER, 0o444),
    ],
)
@pytest.mark.parametrize("cached", [False, True])
def test_guest_cache_rejects_non_executable_or_invalid_elf(tmp_path, payload, mode, cached):
    repo = repository(tmp_path)
    (repo / "guest-input").write_text("source")
    build = cast(
        BuildConfig,
        SimpleNamespace(
            guest_rust_builder=SimpleNamespace(source_roots=("guest-input",)),
        ),
    )
    output = repo / "cache/target/guest"
    output.mkdir(parents=True)
    binary = output / "agent"
    names = (binary.name,)
    calls = 0

    def compile_binaries(_build, _arch, _repo, _output):
        nonlocal calls
        calls += 1
        binary.unlink(missing_ok=True)
        binary.write_bytes(ELF_HEADER if cached else payload)
        binary.chmod(0o555 if cached else mode)
        return [binary]

    with patch(
        "capsem_builder.image.guestbinarycache.guestbuilder.image_tag", return_value="sealed:one"
    ):
        generation = guest_identity(build, "arm64", repo, names)
        if cached:
            binary.write_bytes(payload)
            binary.chmod(mode)
            store(repo, "guest-binaries", generation, output, names)
            assert not guest_current(build, "arm64", repo, output, names)
            materialize(build, "arm64", repo, output, names, compile_binaries)
            assert calls == 1
            assert guest_current(build, "arm64", repo, output, names)
            materialize(build, "arm64", repo, output, names, compile_binaries)
            assert calls == 1, "The repaired generation must be reused"
        else:
            with pytest.raises(ValueError, match="ELF"):
                materialize(build, "arm64", repo, output, names, compile_binaries)
            # Nothing is published: no object and no receipt. The store's lock
            # file may exist -- looking for a cached generation takes it.
            for published in ("blake3", "components"):
                assert not (repo / "cache/objects" / published).exists()


def _stored_kernel(tmp_path: Path) -> tuple[Path, str, Path]:
    repo = repository(tmp_path)
    output = repo / "cache/target/first"
    output.mkdir(parents=True)
    (output / "vmlinuz").write_bytes(b"kernel")
    (output / "initrd.img").write_bytes(b"initrd")
    identity = input_digest({"arch": "x86_64", "source": "retained"})
    store(repo, "kernel", identity, output, ("initrd.img", "vmlinuz"))
    return repo, identity, output


def test_a_pruned_object_makes_restore_a_clean_miss_not_a_failure(tmp_path: Path) -> None:
    """Retention evicts objects; a receipt that outlived one names bytes that
    are gone. That used to raise and fail the build. It is a miss: nothing is
    left half-restored, and the rebuild's store makes the receipt whole again."""
    repo, identity, output = _stored_kernel(tmp_path)
    paths = CachePaths(repository_root=repo, policy=load_policy(repo))
    receipt = paths.stage("objects") / "components" / "kernel" / f"{identity}.json"
    kernel = ObjectRef.model_validate_json(
        json.dumps(json.loads(receipt.read_text())["files"]["vmlinuz"])
    )
    object_path(paths, kernel).unlink()

    target = repo / "cache/target/second"
    assert restore(repo, "kernel", identity, target) is None
    assert not target.exists() or not any(target.iterdir()), "no half-restored generation"

    store(repo, "kernel", identity, output, ("initrd.img", "vmlinuz"))
    assert restore(repo, "kernel", identity, target) is not None
    assert (target / "vmlinuz").read_bytes() == b"kernel"


def test_a_cache_hit_marks_its_receipt_used(tmp_path: Path) -> None:
    """Least-recently-used retention reads the receipt's clock, so each hit
    has to move it or a generation used every day would age out."""
    repo, identity, output = _stored_kernel(tmp_path)
    paths = CachePaths(repository_root=repo, policy=load_policy(repo))
    receipt = paths.stage("objects") / "components" / "kernel" / f"{identity}.json"
    for check in (
        lambda: restore(repo, "kernel", identity, repo / "cache/target/second"),
        lambda: component_current(repo, "kernel", identity, output),
    ):
        os.utime(receipt, ns=(10**9, 10**9))
        assert check() is not None
        assert receipt.stat().st_mtime_ns > 10**9
