"""Regression coverage for the packaged-host SBOM generator."""

from __future__ import annotations

import io
import json
import sys
import tarfile
from pathlib import Path

import pytest
from capsem_builder.release.tools import generate_host_binary_sbom as HOST_SBOM


def _module():
    return HOST_SBOM


def _write_deb_member(path: Path, name: str, payload: bytes) -> None:
    encoded_name = f"{name}/".encode("ascii").ljust(16)
    header = (
        encoded_name
        + b"0".ljust(12)
        + b"0".ljust(6)
        + b"0".ljust(6)
        + b"100644".ljust(8)
        + str(len(payload)).encode("ascii").ljust(10)
        + b"`\n"
    )
    path.write_bytes(b"!<arch>\n" + header + payload + (b"\n" if len(payload) % 2 else b""))


def test_zstd_deb_without_decoder_fails_before_invoking_tar(tmp_path, monkeypatch) -> None:
    artifact = tmp_path / "capsem.deb"
    _write_deb_member(artifact, "data.tar.zst", b"not-needed-for-preflight")
    monkeypatch.setenv("PATH", "")

    with pytest.raises(SystemExit, match=r"zstd.*required.*data\.tar\.zst"):
        _module().deb_entries(artifact)


def test_shared_sbom_distinguishes_installed_paths_and_binary_contents(
    tmp_path, monkeypatch
) -> None:
    artifacts = []
    for architecture, contents in [("amd64", b"amd64 executable"), ("arm64", b"arm64 executable")]:
        data = io.BytesIO()
        with tarfile.open(fileobj=data, mode="w:gz") as payload:
            for name, binary in [
                ("usr/bin/capsem", contents),
                ("usr/local/bin/capsem", contents),
                ("usr/bin/capsem-helper", b"same executable on both architectures"),
            ]:
                member = tarfile.TarInfo(name)
                member.mode = 0o755
                member.size = len(binary)
                payload.addfile(member, io.BytesIO(binary))
        artifact = tmp_path / f"Capsem_0.7.3_{architecture}.deb"
        _write_deb_member(artifact, "data.tar.gz", data.getvalue())
        artifacts.append(str(artifact))

    output = tmp_path / "not-yet-there" / "capsem-sbom.spdx.json"
    argv = ["generate-host-binary-sbom", "--output", str(output)]
    monkeypatch.setattr(sys, "argv", argv + artifacts)
    assert HOST_SBOM.main() == 0
    original = output.read_bytes()
    rows = json.loads(original)["files"]
    assert len(rows) == len({row["SPDXID"] for row in rows}) == 5
    assert [row["fileName"] for row in rows].count("/usr/bin/capsem") == 2
    assert [row["fileName"] for row in rows].count("/usr/local/bin/capsem") == 2

    monkeypatch.setattr(sys, "argv", argv + list(reversed(artifacts)))
    assert HOST_SBOM.main() == 0
    assert output.read_bytes() == original
