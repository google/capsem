"""What a built VM asset is a function of.

`AssetLanes._build` shelled into `capsem-admin image build` for every
architecture and every stage, every run, with no check of any kind. Four consecutive
qualifications of one release spent about twenty-five minutes each rebuilding
both architectures from sources none of them had touched -- the last three
changed only test files and a shell function.

The build cache does carry `assets/` between prefixes, and the lane ignored
it: the only thing consulting it is the `_when_stale` recovery path, which
answers a different question. The lane's own output tree is not carried at
all, so there was nothing to reuse even in principle.

Reuse needs an identity, and the identity has to be wider than it strictly
needs to be. Over-hashing costs a rebuild nobody notices. Under-hashing ships
a stale rootfs into a release, and the run that does it is green. So the roots
are declared in `config/gate.toml`, reviewable in one place, and a root that
does not exist is a typo rather than "nothing here" -- the failure that
quietly shrinks an identity to whatever happened to be present.
"""

from __future__ import annotations

import json
import os
import stat
import tomllib
from collections.abc import Iterator, Mapping
from pathlib import Path

from .. import crypto as blake3
from .config import CONFIG_RELATIVE, GateConfig
from .errors import GateError


def roots(config: GateConfig) -> tuple[str, ...]:
    """Every checkout path a built asset can depend on."""
    return config.assets.identity_roots


#: Checkout-relative TOML files digested as values, with the tables left out.
Projections = Mapping[str, tuple[str, ...]]


def projections(config: GateConfig) -> Projections:
    """The gate's own configuration is an input by value, not by byte."""
    return {
        CONFIG_RELATIVE.as_posix(): config.assets.identity_ignored_gate_tables,
    }


def digest_of(
    root: Path, relatives: tuple[str, ...], projected: Projections | None = None
) -> str:
    """One digest over the declared trees, stable across machines.

    Names are hashed alongside contents: a file that appears changes what the
    initrd packs, and content-only hashing would call that identical.
    """
    digest = blake3.blake3()
    digest.update(b"capsem.asset-lane-input.v3\0")
    for relative, path in _inputs(root, relatives):
        digest.update(relative.encode("utf-8"))
        digest.update(b"\0")
        _feed(digest, path, (projected or {}).get(relative))
        digest.update(b"\0")
    return digest.hexdigest()


def inputs(
    root: Path, relatives: tuple[str, ...], projected: Projections | None = None
) -> dict[str, str]:
    """One digest per input, keyed by checkout-relative path.

    `digest_of` answers "did anything change"; this answers "what", so a stale
    asset can be explained rather than merely rebuilt. Each value covers the
    same facts as the combined digest: mode, kind, and content or link target.
    """
    result: dict[str, str] = {}
    for relative, path in _inputs(root, relatives):
        digest = blake3.blake3()
        _feed(digest, path, (projected or {}).get(relative))
        result[relative] = digest.hexdigest()
    return result


def _inputs(root: Path, relatives: tuple[str, ...]) -> Iterator[tuple[str, Path]]:
    for relative in relatives:
        target = root / relative
        if not target.exists() and not target.is_symlink():
            raise GateError(
                f"asset identity root {relative!r} does not exist under {root}; "
                "a root that is missing reads as 'nothing here' and silently "
                "shrinks the identity to whatever happened to be present"
            )
        for path in sorted(_files(target)):
            yield path.relative_to(root).as_posix(), path


def _projected(path: Path, ignored: tuple[str, ...]) -> bytes:
    """The values a TOML input holds, without the tables no builder reads."""
    try:
        document = tomllib.loads(path.read_text(encoding="utf-8"))
        kept = {name: value for name, value in document.items() if name not in ignored}
        return json.dumps(kept, separators=(",", ":")).encode("utf-8")
    except (ValueError, TypeError) as error:
        raise GateError(f"asset identity input {path} has no stable value form: {error}") from error


def _feed(digest: blake3.Hasher, path: Path, ignored: tuple[str, ...] | None = None) -> None:
    mode = path.lstat().st_mode
    digest.update(f"{stat.S_IMODE(mode):04o}".encode("ascii"))
    digest.update(b"\0")
    if stat.S_ISLNK(mode):
        digest.update(b"symlink\0")
        digest.update(os.readlink(path).encode("utf-8"))
    elif stat.S_ISREG(mode):
        if ignored is None:
            digest.update(b"file\0")
            digest.update(path.read_bytes())
        else:
            digest.update(b"values\0")
            digest.update(_projected(path, ignored))
    else:
        raise GateError(f"asset identity input {path} is not a file or symlink")


def _files(target: Path) -> Iterator[Path]:
    if target.is_symlink() or target.is_file():
        yield target
        return
    for path in target.rglob("*"):
        # `__pycache__` is regenerated per interpreter run and belongs to no
        # asset; hashing it would make every identity unique by accident.
        if (path.is_symlink() or path.is_file()) and "__pycache__" not in path.parts:
            yield path


def lane_identity(config: GateConfig) -> str:
    """The digest a lane records beside its output and checks before rebuilding."""
    return digest_of(config.root, roots(config), projections(config))


def lane_inputs(config: GateConfig) -> dict[str, str]:
    """`lane_identity`, one digest per input, so a stale asset can name them."""
    return inputs(config.root, roots(config), projections(config))
