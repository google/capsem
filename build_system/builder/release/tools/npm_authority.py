"""Prove npm will exchange this workflow's identity before a release is built.

`npm publish` hides a refused exchange and reports only a login error or a 404,
after the native release is already public. The exchange publishes nothing, so
the release asks for it first.
"""

from __future__ import annotations

import json
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlencode, urlsplit
from urllib.request import Request, urlopen

REGISTRY = "https://registry.npmjs.org"
PROJECTS = ("sdk/typescript", "mcp/typescript")
TIMEOUT_SECONDS = 30
MAX_RESPONSE_BYTES = 64 * 1024

Fetch = Callable[[Request], Any]


def _fetch(request: Request) -> Any:
    with urlopen(request, timeout=TIMEOUT_SECONDS) as response:  # nosec B310 - both callers require HTTPS
        return json.loads(response.read(MAX_RESPONSE_BYTES))


def package_names(root: Path) -> tuple[str, ...]:
    return tuple(json.loads((root / project / "package.json").read_text())["name"] for project in PROJECTS)


def _identity(environment: Mapping[str, str], fetch: Fetch) -> str:
    url = environment.get("ACTIONS_ID_TOKEN_REQUEST_URL", "").strip()
    bearer = environment.get("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "").strip()
    if not url or not bearer:
        raise ValueError("npm publication requires GitHub Actions OIDC authority (id-token: write)")
    if urlsplit(url).scheme != "https":
        raise ValueError("GitHub Actions OIDC endpoint must use HTTPS")
    separator = "&" if urlsplit(url).query else "?"
    audience = urlencode({"audience": f"npm:{urlsplit(REGISTRY).hostname}"})
    payload = fetch(Request(f"{url}{separator}{audience}", headers={"Authorization": f"Bearer {bearer}"}))
    token = payload.get("value")
    if not isinstance(token, str) or not token:
        raise ValueError("GitHub Actions returned no OIDC identity")
    return token


def require_npm_authority(
    names: tuple[str, ...], environment: Mapping[str, str], fetch: Fetch = _fetch
) -> None:
    """Report every package npm refuses, never a token or a response body."""
    identity = _identity(environment, fetch)
    refused = []
    for name in names:
        request = Request(
            f"{REGISTRY}/-/npm/v1/oidc/token/exchange/package/{quote(name, safe='@')}",
            method="POST", headers={"Authorization": f"Bearer {identity}"},
        )
        try:
            if not fetch(request).get("token"):
                refused.append(f"{name} (no token)")
        except HTTPError as error:
            refused.append(f"{name} (HTTP {error.code})")
        except URLError:
            refused.append(f"{name} (registry unreachable)")
    if refused:
        raise ValueError(
            "npm refused this workflow as a trusted publisher: " + ", ".join(refused)
            + ". On npmjs.com, set each package's trusted publisher to google/capsem, workflow release.yaml."
        )
