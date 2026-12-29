#!/usr/bin/env python3
"""Refuse a package holding a program that needs a newer macOS than it declares.

The declared minimum is a number someone typed. The linker records the real one
in every Mach-O file, and macOS refuses to start a program on anything older:
the package would install, and nothing in it would run. Reading the load command
needs no Apple tool, so the check is testable anywhere.
"""

from __future__ import annotations

import re
import struct
import sys
from collections.abc import Iterator
from pathlib import Path

FAT_MAGICS = {0xCAFEBABE: (">5I", 2), 0xCAFEBABF: (">2I2QII", 2)}
MACHO_64_LITTLE = 0xFEEDFACF
MACHO_64_HEADER = 32
LC_VERSION_MIN_MACOSX = 0x24
LC_BUILD_VERSION = 0x32
PLATFORM_MACOS = 1

Version = tuple[int, int, int]


def unpack_version(encoded: int) -> Version:
    return encoded >> 16, (encoded >> 8) & 0xFF, encoded & 0xFF


def slices(content: bytes) -> Iterator[bytes]:
    """Each architecture's Mach-O image; none when this is not a Mach-O file."""
    if len(content) < MACHO_64_HEADER:
        return
    if struct.unpack_from("<I", content)[0] == MACHO_64_LITTLE:
        yield content
        return
    magic, count = struct.unpack_from(">2I", content)
    # A Java class file shares the first magic; its next word is far larger.
    if magic not in FAT_MAGICS or count > 16:
        return
    layout, offset_field = FAT_MAGICS[magic]
    for index in range(count):
        entry = struct.unpack_from(layout, content, 8 + index * struct.calcsize(layout))
        start, size = entry[offset_field], entry[offset_field + 1]
        yield content[start : start + size]


def required_macos(image: bytes) -> Version | None:
    """The oldest macOS one image runs on, as its linker recorded it."""
    commands = struct.unpack_from("<I", image, 16)[0]
    offset = MACHO_64_HEADER
    for _ in range(commands):
        command, size = struct.unpack_from("<2I", image, offset)
        if command == LC_BUILD_VERSION:
            platform, minimum = struct.unpack_from("<2I", image, offset + 8)
            if platform == PLATFORM_MACOS:
                return unpack_version(minimum)
        elif command == LC_VERSION_MIN_MACOSX:
            return unpack_version(struct.unpack_from("<I", image, offset + 8)[0])
        if size < 8:
            raise ValueError("malformed load command")
        offset += size
    return None


def declared_minimum(distribution: Path) -> Version:
    found = re.findall(r'<os-version min="(\d+)\.(\d+)(?:\.(\d+))?"', distribution.read_text(encoding="utf-8"))
    if len(found) != 1:
        raise SystemExit(f"expected one minimum macOS version in {distribution}, found {len(found)}")
    major, minor, patch = found[0]
    return int(major), int(minor), int(patch or 0)


def problems(payload: Path, declared: Version) -> list[str]:
    spelled = ".".join(map(str, declared[:2]))
    found = []
    for path in sorted(payload.rglob("*")):
        if path.is_symlink() or not path.is_file():
            continue
        name = path.relative_to(payload)
        for image in slices(path.read_bytes()):
            try:
                required = required_macos(image)
            except (struct.error, ValueError):
                found.append(f"{name}: unreadable Mach-O load commands")
                continue
            if required is None:
                found.append(f"{name}: records no minimum macOS version")
            elif required > declared:
                needs = ".".join(map(str, required[:2]))
                found.append(f"{name}: needs macOS {needs}, but the package declares {spelled}")
    return found


def main() -> None:
    payload, distribution = map(Path, sys.argv[1:])
    if found := problems(payload, declared_minimum(distribution)):
        raise SystemExit(
            "ERROR: programs in this package do not run on the macOS version it declares.\n"
            "Build with MACOSX_DEPLOYMENT_TARGET set to the declared version, or raise it.\n  " + "\n  ".join(found)
        )


if __name__ == "__main__":
    main()
