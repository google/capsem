"""Native runtime adapters inventory only explicitly owned resources."""

import json
from pathlib import Path

import pytest
from capsem_builder.cache import dockeradapter, tartadapter
from capsem_builder.cache.contract import CacheScope, PruneStrategy
from capsem_builder.cache.dockerformat import timestamp
from capsem_builder.cache.runtimemodels import (
    DockerRuntimePolicy,
    ResourceKind,
    RuntimeCommandResult,
    TartRuntimePolicy,
)


def command(argv: tuple[str, ...], stdout: str = "", returncode: int = 0) -> RuntimeCommandResult:
    return RuntimeCommandResult(
        argv=argv,
        returncode=returncode,
        stdout=stdout,
        stderr="" if returncode == 0 else "unavailable",
        duration_ms=1,
    )


def docker_policy() -> DockerRuntimePolicy:
    return DockerRuntimePolicy(
        description="Docker test cache",
        scope=CacheScope.DOCKER,
        warm_size_bytes=80_000_000_000,
        max_size_bytes=100_000_000_000,
        prune_strategy=PruneStrategy.DOCKER,
        kind="docker",
        command="docker",
        timeout_seconds=30,
        mutation_timeout_seconds=600,
        inventory_retry_attempts=3,
        inventory_retry_delay_milliseconds=0,
        log_stage="logs",
        image_prefixes=("capsem-",),
        container_prefixes=("capsem-",),
        volume_prefixes=("capsem-package-target-",),
        build_cache_owned=True,
        maximum_age_hours=72,
        keep_image_generations=2,
    )


@pytest.mark.parametrize("created", [
    "2026-08-01 00:00:00 +0000 UTC",
    "2026-07-31 20:00:00 -0400 EDT",
    "2026-08-01 02:00:00 +0200 CEST",
])
def test_docker_inventory_reconciles_native_categories_and_owned_resources(created: str) -> None:
    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        if argv[1:4] == ("system", "df", "-v"):
            return command(
                argv,
                '{"Volumes":[{"Name":"capsem-package-target-arm64",'
                '"Size":"2GB","Links":"0","CreatedAt":"2026-08-01T00:00:00Z"},'
                '{"Name":"foreign","Size":"9GB","Links":"0"}]}',
            )
        if argv[1:3] == ("system", "df"):
            return command(
                argv,
                "\n".join(
                    (
                        '{"Type":"Images","TotalCount":"2","Active":"0",'
                        '"Size":"12GB","Reclaimable":"4GB (33%)"}',
                        '{"Type":"Build Cache","TotalCount":"8","Active":"0",'
                        '"Size":"90GB","Reclaimable":"30GB"}',
                    )
                ),
            )
        if argv[1:3] == ("container", "ls"):
            return command(
                argv,
                '{"ID":"container-1","Names":"capsem-old","Image":"capsem-tool:one",'
                '"State":"exited","Size":"3MB (virtual 1GB)",'
                f'"CreatedAt":{json.dumps(created)}}}',
            )
        if argv[1:3] == ("image", "ls"):
            return command(
                argv,
                "\n".join(
                    (
                        '{"ID":"sha256:owned","Repository":"capsem-tool"}',
                        '{"ID":"sha256:foreign","Repository":"ubuntu"}',
                    )
                ),
            )
        if argv[1:3] == ("image", "inspect"):
            return command(
                argv,
                'sha256:owned\\t2026-08-02T00:00:00Z\\t6000000000\\t["capsem-tool:one"]',
            )
        raise AssertionError(argv)

    report = dockeradapter.inventory("docker", docker_policy(), runner=runner, now_ns=1)

    assert report.available is True
    container = next(row for row in report.resources if row.kind == ResourceKind.CONTAINER)
    assert container.created_ns == timestamp("2026-08-01T00:00:00Z")
    assert report.native_bytes == 102_000_000_000
    assert report.owned_bytes == 98_003_000_000
    assert [resource.kind for resource in report.resources] == [
        ResourceKind.IMAGE,
        ResourceKind.CONTAINER,
        ResourceKind.VOLUME,
        ResourceKind.BUILD_CACHE,
    ]
    assert report.resources[0].protected is True
    assert report.resources[0].owned is True


@pytest.mark.parametrize(("state", "owned_bytes"), [("running", 0), ("exited", 72_400_000_000)])
def test_docker_running_container_is_live_work_not_retained_cache(state: str, owned_bytes: int) -> None:
    """The overlay2 graph driver sizes a container by apparent bytes, so the
    installed service's 64 GiB sparse overlay template made the gate's own
    live install container read 72 GB and failed every hosted test-install
    for days. A running container is the work the gate holds and tears down;
    it becomes cache, and counts, only once it stops."""

    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        if argv[1:3] == ("container", "ls"):
            return command(
                argv,
                '{"ID":"container-1","Names":"capsem-install-test","Image":"capsem-install-test:one",'
                f'"State":"{state}","Size":"72.4GB (virtual 77GB)",'
                '"CreatedAt":"2026-10-04 20:42:04 +0000 UTC"}',
            )
        if argv[1:4] == ("system", "df", "-v"):
            return command(argv, '{"Volumes":[]}')
        if argv[1:3] in (("system", "df"), ("image", "ls")):
            return command(argv)
        raise AssertionError(argv)

    report = dockeradapter.inventory("docker", docker_policy(), runner=runner, now_ns=1)

    container = next(row for row in report.resources if row.kind == ResourceKind.CONTAINER)
    assert container.logical_bytes == 72_400_000_000
    assert report.owned_bytes == owned_bytes


def test_docker_unavailable_is_typed_without_guessing_empty_state() -> None:
    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        return command(argv, returncode=127)

    report = dockeradapter.inventory("docker", docker_policy(), runner=runner, now_ns=1)

    assert report.available is False
    assert report.error == "unavailable"
    assert report.resources == ()


def test_docker_inventory_retries_only_transient_snapshot_accounting() -> None:
    attempts = 0

    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        nonlocal attempts
        attempts += 1
        if attempts < 3:
            return RuntimeCommandResult(
                argv=argv,
                returncode=1,
                stdout="",
                stderr=(
                    "failed to calculate image disk usage: NotFound: "
                    "snapshot stale-view does not exist: not found"
                ),
                duration_ms=1,
            )
        return command(
            argv,
            '{"Type":"Build Cache","TotalCount":"1","Active":"0","Size":"50B","Reclaimable":"40B"}',
        )

    storage = dockeradapter.categories(docker_policy(), runner=runner)

    assert attempts == 3
    assert storage[0].name == "Build Cache"


def test_docker_inventory_normalizes_negative_reclaimable_accounting() -> None:
    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        return command(
            argv,
            '{"Type":"Images","TotalCount":"34","Active":"0",'
            '"Size":"33.14GB","Reclaimable":"-1.103e+09B (-3%)"}',
        )

    storage = dockeradapter.categories(docker_policy(), runner=runner)

    assert storage[0].logical_bytes == 33_140_000_000
    assert storage[0].reclaimable_bytes == 0


def test_docker_inventory_rejects_negative_total_size() -> None:
    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        return command(
            argv,
            '{"Type":"Images","TotalCount":"34","Active":"0","Size":"-1B","Reclaimable":"0B"}',
        )

    try:
        dockeradapter.categories(docker_policy(), runner=runner)
    except ValueError as error:
        assert "unsupported Docker size" in str(error)
    else:
        raise AssertionError("negative total size must fail closed")


def tart_policy(tmp_path: Path) -> TartRuntimePolicy:
    return TartRuntimePolicy(
        description="Tart test cache",
        scope=CacheScope.TART,
        warm_size_bytes=80 * 1024**3,
        max_size_bytes=100 * 1024**3,
        prune_strategy=PruneStrategy.TART,
        kind="tart",
        command="tart",
        timeout_seconds=30,
        mutation_timeout_seconds=60,
        log_stage="logs",
        vm_prefixes=("capsem-glowup-",),
        base_images=("base@sha256:" + "a" * 64,),
        home=str(tmp_path),
    )


def test_tart_inventory_preserves_foreign_and_running_vms(tmp_path: Path) -> None:
    policy = tart_policy(tmp_path)

    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        return command(
            argv,
            '[{"Name":"capsem-glowup-old","Source":"local","Running":false,"Size":2},'
            '{"Name":"capsem-glowup-live","Source":"local","Running":true,"Size":3},'
            '{"Name":"personal","Source":"local","Running":false,"Size":99}]',
        )

    report = tartadapter.inventory("tart", policy, runner=runner, now_ns=1)

    assert [resource.identity for resource in report.resources] == [
        "capsem-glowup-live",
        "capsem-glowup-old",
        "personal",
    ]
    assert report.resources[0].protected is True
    assert report.resources[2].owned is False
    assert report.owned_bytes == 5 * 1024**3


@pytest.mark.parametrize("reverse", [False, True])
def test_tart_inventory_bills_physical_oci_images_once(tmp_path: Path, reverse: bool) -> None:
    repository = tmp_path / "cache" / "OCIs" / "base"
    first, second = "sha256:" + "a" * 64, "sha256:" + "b" * 64
    for digest in (first, second):
        (repository / digest).mkdir(parents=True)
    (repository / "latest").symlink_to(first, target_is_directory=True)
    rows = [
        {"Name": f"base@{first}", "Source": "OCI", "Size": 33},
        {
            "Name": "base:latest",
            "Source": "OCI",
            "Size": 33,
            "Accessed": "2026-09-08T00:00:00Z",
            "Running": True,
        },
        {"Name": f"base@{second}", "Source": "OCI", "Size": 33},
        {"Name": "capsem-glowup-clone", "Source": "local", "Size": 33},
    ]
    if reverse:
        rows.reverse()

    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        return command(argv, json.dumps(rows))

    report = tartadapter.inventory("tart", tart_policy(tmp_path), runner=runner, now_ns=1)

    assert report.available, report.error
    assert report.owned_bytes == 99 * 1024**3
    assert len(report.resources) == 3
    base = next(item for item in report.resources if f"base@{first}" in item.names)
    assert set(base.names) == {f"base@{first}", "base:latest"}
    assert base.active and base.protected and base.owned
    assert base.last_used_ns == 1788825600000000000
    assert base.logical_bytes == 33 * 1024**3


def test_tart_inventory_rejects_missing_oci_backing_directory(tmp_path: Path) -> None:
    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        return command(argv, '[{"Name":"base:latest","Source":"OCI","Size":33}]')

    report = tartadapter.inventory("tart", tart_policy(tmp_path), runner=runner, now_ns=1)

    assert not report.available
    assert report.error and "base" in report.error
    assert not report.resources


@pytest.mark.parametrize(
    ("rows", "owned"),
    [
        ([{"Shared": "true", "Size": "15GB"}, {"Shared": "false", "Size": "1GB"}], 1_000_000_000),
        ([{"Shared": False, "Size": "1GB"}, {"Shared": True, "Size": "15GB"}], 1_000_000_000),
        ([{"Shared": "true", "Size": "15GB"}], 16_000_000_000),
        ([{"Shared": "unknown", "Size": "15GB"}, {"Shared": False, "Size": "1GB"}], 16_000_000_000),
    ],
)
def test_buildkit_budget_counts_private_layers_only_with_complete_inventory(rows, owned) -> None:
    # The builder ignores layers shared with images when applying a byte target.
    # Keep the full native total when the two Docker snapshots disagree.
    def runner(argv: tuple[str, ...], _timeout: int) -> RuntimeCommandResult:
        if argv[1:4] == ("system", "df", "-v"):
            return command(argv, json.dumps({"Volumes": [], "BuildCache": rows}))
        if argv[1:3] == ("system", "df"):
            return command(
                argv,
                '{"Type":"Build Cache","TotalCount":"2","Active":"0","Size":"16GB","Reclaimable":"1GB"}',
            )
        if argv[1:3] in (("container", "ls"), ("image", "ls")):
            return command(argv)
        raise AssertionError(argv)

    report = dockeradapter.inventory("docker", docker_policy(), runner=runner, now_ns=1)
    assert report.available
    assert report.native_bytes == 16_000_000_000
    assert report.owned_bytes == owned
    assert report.resources[0].logical_bytes == owned
