"""Published client packages install their own version and carry the license."""

import re
from pathlib import Path

import pytest
import tomllib

ROOT = Path(__file__).resolve().parents[2]
PACKAGES = ("sdk/python", "sdk/typescript", "sdk/rust", "mcp/typescript", "integrations/inspect-ai")
DOCUMENTS = ("web/docs/src/content/docs", "skills")
PIN = re.compile(
    r"@capsem/(?:sdk|mcp)@(?P<npm>[\w.-]+)"
    r"|\bcapsem==(?P<pypi>[\w.-]+)"
    r"|capsem\.git\s+--(?P<ref>tag|rev|branch)\s+(?P<git>\S+)"
)
RATIONALE = (
    "A README ships inside its package. A pin left at an older version installs a client that "
    "rejects the options the same page documents."
)


def _version() -> str:
    return tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]


def _wrong_pins(text: str, version: str) -> list[str]:
    wrong = []
    for match in PIN.finditer(text):
        exact = match["ref"] == "tag" and match["git"] == f"v{version}" if match["ref"] else (
            (match["npm"] or match["pypi"]).rstrip(".") == version
        )
        if not exact:
            wrong.append(match[0])
    return wrong


def _documents() -> list[Path]:
    paths = [ROOT / package / "README.md" for package in PACKAGES]
    for root in DOCUMENTS:
        paths += [path for path in (ROOT / root).rglob("*.md*") if path.suffix in {".md", ".mdx"}]
    return paths


def test_every_documented_client_pin_is_this_release() -> None:
    version = _version()
    wrong = {str(path.relative_to(ROOT)): pins for path in _documents() if (pins := _wrong_pins(path.read_text(), version))}
    assert not wrong, f"{RATIONALE} {wrong}"


@pytest.mark.parametrize("text", [
    "npm install @capsem/sdk@0.7.0", "npm install -g @capsem/mcp@latest", "pip install capsem==0.7.2",
    "cargo add capsem-sdk --git https://github.com/google/capsem.git --rev abc123",
    "cargo add capsem-sdk --git https://github.com/google/capsem.git --tag v0.7.2",
])
def test_the_pin_guard_rejects_another_version(text: str) -> None:
    assert _wrong_pins(text, "0.8.0")


@pytest.mark.parametrize("package", PACKAGES)
def test_each_client_package_carries_the_repository_license(package: str) -> None:
    # npm and cargo skip a link that leaves the package, so this is a real copy.
    license_file = ROOT / package / "LICENSE"
    assert license_file.is_file() and not license_file.is_symlink(), package
    assert license_file.read_bytes() == (ROOT / "LICENSE").read_bytes(), package
