"""A macOS package may only declare a minimum its programs really run on."""

import struct
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
CHECK = ROOT / "build_system/packaging/macos/check-macos-floor.py"
BUILD = ROOT / "build_system/packaging/macos/build-pkg.sh"


def image(major: int, minor: int = 0, *, legacy: bool = False, platform: int = 1, versioned: bool = True) -> bytes:
    """A Mach-O header with an unrelated load command before the version."""
    minimum = major << 16 | minor << 8
    commands = [struct.pack("<2I16s", 0x1B, 24, b"u" * 16)]
    if versioned and legacy:
        commands.append(struct.pack("<4I", 0x24, 16, minimum, minimum))
    elif versioned:
        commands.append(struct.pack("<6I", 0x32, 24, platform, minimum, 15 << 16, 0))
    body = b"".join(commands)
    return struct.pack("<8I", 0xFEEDFACF, 0x0100000C, 0, 2, len(commands), len(body), 0, 0) + body


def universal(*images: bytes) -> bytes:
    offset, header, body = 8 + 20 * len(images), b"", b""
    for content in images:
        header += struct.pack(">5I", 0x0100000C, 0, offset + len(body), len(content), 0)
        body += content
    return struct.pack(">2I", 0xCAFEBABE, len(images)) + header + body


def check(tmp_path: Path, content: bytes, declared: str = "14.0") -> subprocess.CompletedProcess[str]:
    program = tmp_path / "payload/bin/capsem"
    program.parent.mkdir(parents=True)
    program.write_bytes(content)
    distribution = tmp_path / "distribution.xml"
    distribution.write_text(f'<allowed-os-versions><os-version min="{declared}"/></allowed-os-versions>')
    return subprocess.run(
        [sys.executable, str(CHECK), str(tmp_path / "payload"), str(distribution)], capture_output=True, text=True
    )


@pytest.mark.parametrize(
    "content",
    [
        image(14), image(11), image(13, 5, legacy=True), universal(image(11), image(14)),
        b"#!/bin/sh\necho a script needs no macOS version\n", b"", b"\xca\xfe\xba\xbe\x00\x00\x00\x41" + b"java" * 9,
    ],
    ids=["exact", "older", "legacy-command", "universal", "script", "empty", "java-class"],
)
def test_a_package_whose_programs_run_on_the_declared_macos_is_accepted(tmp_path: Path, content: bytes) -> None:
    result = check(tmp_path, content)
    assert result.returncode == 0, result.stderr


@pytest.mark.parametrize(
    ("content", "reason"),
    [
        (image(15), "needs macOS 15.0, but the package declares 14.0"),
        (image(14, 2), "needs macOS 14.2"),
        (image(15, legacy=True), "needs macOS 15.0"),
        (universal(image(14), image(15)), "needs macOS 15.0"),
        (image(14, versioned=False), "records no minimum macOS version"),
        (image(14, platform=2), "records no minimum macOS version"),
        (image(14)[:40], "unreadable Mach-O load commands"),
    ],
    ids=["newer", "newer-minor", "legacy-newer", "one-slice-newer", "no-version", "other-platform", "truncated"],
)
def test_a_program_the_declared_macos_cannot_run_is_refused(tmp_path: Path, content: bytes, reason: str) -> None:
    result = check(tmp_path, content)
    assert result.returncode == 1
    assert f"bin/capsem: {reason}" in result.stderr


def test_the_package_build_checks_its_payload_before_building() -> None:
    script = BUILD.read_text(encoding="utf-8")
    call = 'python3 "$SCRIPT_DIR/check-macos-floor.py" "$WORK_DIR/payload" "$SCRIPT_DIR/pkg-distribution.xml"'
    assert script.count(call) == 1
    assert script.index(call) < script.index("pkgbuild --analyze")
