"""Only the exact native release may publish its dependency-ordered clients."""

from email.message import Message
from pathlib import Path
from urllib.error import HTTPError

import pytest
from capsem_builder.gate.config import load
from capsem_builder.release.tools import client_publishers
from capsem_builder.release.tools.client_package_archives import Package
from capsem_builder.release.tools.client_publishers import (
    require_credentials,
    require_source_context,
    validate_order,
)

SOURCE = "a" * 40


@pytest.mark.parametrize("missing", [None, "PYPI_TOKEN"])
def test_missing_publisher_is_reported_by_name_without_secret_values(missing: str | None) -> None:
    environment = {"PYPI_TOKEN": "test-secret-value"}
    if missing:
        environment[missing] = ""
        with pytest.raises(ValueError, match=missing) as error:
            require_credentials(environment)
        assert "test-secret-value" not in str(error.value)
    else:
        require_credentials(environment)


@pytest.mark.parametrize("mutation", [None, "source", "ref", "repository", "head", "tag", "dirty"])
def test_only_clean_exact_immutable_source_context_is_accepted(mutation: str | None) -> None:
    environment = {"GITHUB_SHA": SOURCE, "GITHUB_REF": f"refs/tags/capsem-source-{SOURCE}", "GITHUB_REPOSITORY": "google/capsem"}
    head, tag, dirty = SOURCE, SOURCE, False
    if mutation in {"source", "ref", "repository"}:
        environment[{"source": "GITHUB_SHA", "ref": "GITHUB_REF", "repository": "GITHUB_REPOSITORY"}[mutation]] = "wrong"
    elif mutation == "head":
        head = "b" * 40
    elif mutation == "tag":
        tag = "b" * 40
    elif mutation == "dirty":
        dirty = True
    if mutation:
        with pytest.raises(ValueError):
            require_source_context(SOURCE, environment, head, tag, dirty)
    else:
        require_source_context(SOURCE, environment, head, tag, dirty)


@pytest.mark.parametrize("mutation", [None, "reverse", "missing", "version", "duplicate"])
def test_a_consumer_never_publishes_ahead_of_its_exact_dependency(mutation: str | None) -> None:
    sdk = Package("npm", "@capsem/sdk", "0.7.1", "sdk/typescript", (Path("sdk.tgz"),))
    mcp = Package("npm", "@capsem/mcp", "0.7.1", "mcp/typescript", (Path("mcp.tgz"),), ((sdk.name, sdk.version),))
    packages = [sdk, mcp]
    if mutation == "reverse":
        packages.reverse()
    elif mutation == "missing":
        packages.remove(sdk)
    elif mutation == "version":
        packages[0] = Package(sdk.registry, sdk.name, "0.7.0", sdk.project, sdk.archives)
    elif mutation == "duplicate":
        packages.append(sdk)
    if mutation:
        with pytest.raises(ValueError):
            validate_order(tuple(packages))
    else:
        validate_order(tuple(packages))


def test_trusted_npm_upload_preserves_oidc_and_discards_registry_tokens(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    package = Package("npm", "@capsem/sdk", "0.7.1", "sdk/typescript", (tmp_path / "sdk.tgz",))
    commands = []
    def run(_config, argv, environment):
        commands.append((argv, environment))
    monkeypatch.setattr(client_publishers, "_run", run)
    environment = {"GITHUB_ACTIONS": "true", "ACTIONS_ID_TOKEN_REQUEST_URL": "https://example.invalid/oidc",
                   "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "ephemeral", "PYPI_TOKEN": "private",
                   "NPM_TOKEN": "private", "CARGO_REGISTRY_TOKEN": "private", "NODE_AUTH_TOKEN": "private"}
    config = load(Path(__file__).resolve().parents[3])
    client_publishers._upload(config, package, list(package.archives), environment)
    assert len(commands) == 1
    argv, child = commands[0]
    assert argv[:2] == ["npm", "publish"]
    assert "--provenance" in argv and "--ignore-scripts" in argv
    assert child["ACTIONS_ID_TOKEN_REQUEST_TOKEN"] == "ephemeral"
    assert not {"PYPI_TOKEN", "NPM_TOKEN", "CARGO_REGISTRY_TOKEN", "NODE_AUTH_TOKEN"} & child.keys()


def test_cargo_is_deferred_before_any_registry_access(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    package = Package("crates", "capsem-sdk", "0.7.1", "sdk/rust", (tmp_path / "sdk.crate",))
    def forbidden(*_args):
        pytest.fail("Deferred Cargo publication must not access a registry or run a command")
    monkeypatch.setattr(client_publishers, "inspect", forbidden)
    monkeypatch.setattr(client_publishers, "_run", forbidden)
    client_publishers.publish(load(Path(__file__).resolve().parents[3]), (package,), {"PYPI_TOKEN": "fixture"})


@pytest.mark.parametrize("missing", ["GITHUB_ACTIONS", "ACTIONS_ID_TOKEN_REQUEST_URL", "ACTIONS_ID_TOKEN_REQUEST_TOKEN"])
def test_npm_upload_requires_trusted_ci_context(tmp_path: Path, missing: str) -> None:
    package = Package("npm", "@capsem/sdk", "0.7.1", "sdk/typescript", (tmp_path / "sdk.tgz",))
    environment = {"GITHUB_ACTIONS": "true", "ACTIONS_ID_TOKEN_REQUEST_URL": "https://example.invalid/oidc",
                   "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "ephemeral"}
    environment.pop(missing)
    with pytest.raises(ValueError, match="OIDC"):
        client_publishers._upload(load(Path(__file__).resolve().parents[3]), package, list(package.archives), environment)


def test_trusted_npm_upload_does_not_read_legacy_registry_credential_files(tmp_path, monkeypatch):
    import os

    package = Package("npm", "@capsem/sdk", "0.7.2", "sdk/typescript", (tmp_path / "sdk.tgz",))
    legacy = tmp_path / "legacy.npmrc"
    legacy.write_text("//registry.npmjs.org/:_authToken=fixture-registry-canary\n")
    environment = {"PATH": os.defpath, "GITHUB_ACTIONS": "true",
                   "ACTIONS_ID_TOKEN_REQUEST_URL": "https://example.invalid/oidc",
                   "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "ephemeral",
                   "NPM_CONFIG_USERCONFIG": str(legacy), "NPM_CONFIG_GLOBALCONFIG": str(legacy),
                   "NpM_CoNfIg__authToken": "fixture-registry-canary"}

    def run(_config, _argv, child):
        assert "fixture-registry-canary" not in child.values()
        assert child["NPM_CONFIG_USERCONFIG"] != child["NPM_CONFIG_GLOBALCONFIG"]
        for name in ("NPM_CONFIG_USERCONFIG", "NPM_CONFIG_GLOBALCONFIG"):
            assert "fixture-registry-canary" not in Path(child[name]).read_text()
        assert child["ACTIONS_ID_TOKEN_REQUEST_TOKEN"] == "ephemeral"

    monkeypatch.setattr(client_publishers, "_run", run)
    client_publishers._upload(load(Path(__file__).resolve().parents[3]), package, list(package.archives), environment)


@pytest.mark.parametrize("ready_after", [600, None])
def test_an_accepted_upload_is_awaited_through_slow_registry_processing(
    monkeypatch: pytest.MonkeyPatch, ready_after: int | None
) -> None:
    package = Package("npm", "@capsem/sdk", "0.8.0", "sdk/typescript", (Path("sdk.tgz"),))
    clock = 0.0

    def sleep(seconds: float) -> None:
        nonlocal clock
        clock += seconds

    def inspect(_package: Package, *_registries: object) -> dict[Path, str]:
        ready = ready_after is not None and clock >= ready_after
        if not ready and clock >= 300:
            raise HTTPError("https://registry.npmjs.org/sdk.tgz", 404, "listed before its archive", Message(), None)
        return {package.archives[0]: "public"} if ready else {}

    monkeypatch.setattr(client_publishers.time, "monotonic", lambda: clock)
    monkeypatch.setattr(client_publishers.time, "sleep", sleep)
    monkeypatch.setattr(client_publishers, "inspect", inspect)
    if ready_after is None:
        with pytest.raises(ValueError, match="did not expose"):
            client_publishers._await_public(package)
        assert clock < 30 * 60
    else:
        client_publishers._await_public(package)
        assert clock == ready_after


def test_a_registry_error_other_than_not_yet_available_stops_at_once(monkeypatch: pytest.MonkeyPatch) -> None:
    package = Package("npm", "@capsem/sdk", "0.8.0", "sdk/typescript", (Path("sdk.tgz"),))

    def inspect(_package: Package, *_registries: object) -> dict[Path, str]:
        raise HTTPError("https://registry.npmjs.org/sdk.tgz", 403, "forbidden", Message(), None)

    monkeypatch.setattr(client_publishers, "inspect", inspect)
    with pytest.raises(HTTPError, match="403"):
        client_publishers._await_public(package)
