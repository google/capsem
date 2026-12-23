"""A release learns that npm will refuse it before it builds anything."""

from email.message import Message
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import Request

import pytest
from capsem_builder.release.tools.npm_authority import package_names, require_npm_authority

ROOT = Path(__file__).resolve().parents[3]
NAMES = ("@capsem/sdk", "@capsem/mcp")
ENVIRONMENT = {
    "ACTIONS_ID_TOKEN_REQUEST_URL": "https://actions.invalid/token?api-version=2",
    "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "request-secret",
}


class Registry:
    """Answers the identity request, then one scripted reply per package."""

    def __init__(self, **replies: object) -> None:
        self.replies = replies
        self.requests: list[Request] = []

    def __call__(self, request: Request) -> object:
        self.requests.append(request)
        if request.full_url.startswith("https://actions.invalid/"):
            return {"value": "identity-secret"}
        reply = self.replies.get(request.full_url.rsplit("%2F", 1)[1], {"token": "npm-secret"})
        if isinstance(reply, Exception):
            raise reply
        return reply


def _http(code: int) -> HTTPError:
    return HTTPError("https://registry.npmjs.org", code, "body-secret", Message(), None)


def test_the_checked_names_are_the_packages_the_release_publishes() -> None:
    assert package_names(ROOT) == NAMES


def test_each_package_exchanges_an_identity_scoped_to_npm() -> None:
    registry = Registry()
    require_npm_authority(NAMES, ENVIRONMENT, registry)
    identity, *exchanges = registry.requests
    assert identity.full_url == "https://actions.invalid/token?api-version=2&audience=npm%3Aregistry.npmjs.org"
    assert identity.get_header("Authorization") == "Bearer request-secret"
    assert [(item.get_method(), item.full_url) for item in exchanges] == [
        ("POST", f"https://registry.npmjs.org/-/npm/v1/oidc/token/exchange/package/@capsem%2F{name}")
        for name in ("sdk", "mcp")
    ]
    assert {item.get_header("Authorization") for item in exchanges} == {"Bearer identity-secret"}


def test_every_refused_package_is_named_without_secrets() -> None:
    with pytest.raises(ValueError) as error:
        require_npm_authority(NAMES, ENVIRONMENT, Registry(sdk=_http(404), mcp={}))
    message = str(error.value)
    assert "@capsem/sdk (HTTP 404)" in message and "@capsem/mcp (no token)" in message
    assert "release.yaml" in message
    assert "secret" not in message


def test_an_unreachable_registry_stops_the_release() -> None:
    with pytest.raises(ValueError, match="unreachable"):
        require_npm_authority(NAMES, ENVIRONMENT, Registry(mcp=URLError("down")))


@pytest.mark.parametrize("missing", sorted(ENVIRONMENT))
def test_a_job_without_oidc_permission_is_refused_before_any_request(missing: str) -> None:
    registry = Registry()
    with pytest.raises(ValueError, match="id-token"):
        require_npm_authority(NAMES, {**ENVIRONMENT, missing: ""}, registry)
    assert not registry.requests


def test_the_identity_request_is_never_sent_in_clear_text() -> None:
    registry = Registry()
    with pytest.raises(ValueError, match="HTTPS"):
        require_npm_authority(NAMES, {**ENVIRONMENT, "ACTIONS_ID_TOKEN_REQUEST_URL": "http://actions.invalid/t"}, registry)
    assert not registry.requests
