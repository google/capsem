"""An asset identity counts what can change a built byte, and nothing else.

Two inputs rebuilt every kernel, rootfs, initrd and guest agent for edits that
could not reach them: an advisory-ignore comment in `.cargo/audit.toml`, and a
comment or a test deadline in `config/gate.toml` (issue #385). Both are held
here from each side: the edit that must not count, and its neighbour that must.
"""

from __future__ import annotations

import ast
import shutil
from pathlib import Path

import pytest
from capsem_builder.gate import assetidentity
from capsem_builder.gate import config as gate_config
from capsem_builder.gate.errors import GateError

PROJECT_ROOT = Path(__file__).resolve().parents[3]
CONFIG = gate_config.load(PROJECT_ROOT)
IGNORED = CONFIG.assets.identity_ignored_gate_tables

#: The gate modules between a source checkout and a built asset. Everything
#: under `build_system/builder/image` joins them.
ASSET_BUILDERS = (
    "assetdependencies",
    "assetlanes",
    "crossexec",
    "docker",
    "dockerimage",
    "guestcommands",
    "imagebases",
    "imagebuild",
    "imageidentity",
    "initrd",
    "initrdactions",
    "initrdpaths",
    "privateimagecache",
)


@pytest.fixture
def checkout(tmp_path: Path) -> Path:
    for relative in ("config/gate.toml", ".cargo/config.toml", ".cargo/audit.toml"):
        target = tmp_path / relative
        target.parent.mkdir(exist_ok=True)
        shutil.copy2(PROJECT_ROOT / relative, target)
    return tmp_path


def _identity(root: Path) -> str:
    present = tuple(name for name in CONFIG.assets.identity_roots if (root / name).exists())
    assert {"config", ".cargo/config.toml"} <= set(present)
    return assetidentity.digest_of(root, present, assetidentity.projections(CONFIG))


def _edit(path: Path, old: str, new: str) -> None:
    text = path.read_text(encoding="utf-8")
    assert old in text, f"{path} no longer holds {old!r}"
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


def test_an_advisory_ignore_does_not_change_the_assets(checkout: Path) -> None:
    before = _identity(checkout)
    (checkout / ".cargo/audit.toml").write_text("[advisories]\nignore = []\n", encoding="utf-8")
    assert _identity(checkout) == before


def test_the_cross_linker_configuration_changes_the_assets(checkout: Path) -> None:
    before = _identity(checkout)
    _edit(checkout / ".cargo/config.toml", 'linker = "rust-lld"', 'linker = "ld.lld"')
    assert _identity(checkout) != before


def test_a_gate_comment_or_test_budget_does_not_change_the_assets(checkout: Path) -> None:
    before = _identity(checkout)
    gate = checkout / "config/gate.toml"
    _edit(gate, "[assets]\n", "# an explanation\n[assets]\n")
    assert _identity(checkout) == before
    workers = CONFIG.suites.pytest.inspect_workers
    _edit(gate, f"inspect_workers = {workers}", f"inspect_workers = {workers + 1}")
    assert _identity(checkout) == before


@pytest.mark.parametrize(
    ("old", "new"),
    [
        ('lane_templates = ["kernel", "rootfs"]', 'lane_templates = ["rootfs", "kernel"]'),
        ("[imagebuild]\n", '[imagebuild]\nunreviewed = "value"\n'),
        ("[imagebuild]\n", "[a_new_table]\nvalue = 1\n\n[imagebuild]\n"),
    ],
)
def test_a_build_setting_or_an_unknown_table_changes_the_assets(
    checkout: Path, old: str, new: str
) -> None:
    before = _identity(checkout)
    _edit(checkout / "config/gate.toml", old, new)
    assert _identity(checkout) != before


def test_the_mode_of_a_projected_file_still_counts(checkout: Path) -> None:
    before = _identity(checkout)
    (checkout / "config/gate.toml").chmod(0o755)
    assert _identity(checkout) != before


def test_a_projected_file_that_does_not_parse_is_refused(checkout: Path) -> None:
    (checkout / "config/gate.toml").write_text("[assets\n", encoding="utf-8")
    with pytest.raises(GateError, match="no stable value form"):
        _identity(checkout)


def test_the_stale_report_names_the_same_inputs_as_the_identity(checkout: Path) -> None:
    projected = assetidentity.projections(CONFIG)
    before = assetidentity.inputs(checkout, ("config",), projected)
    _edit(checkout / "config/gate.toml", "[assets]\n", "# an explanation\n[assets]\n")
    assert assetidentity.inputs(checkout, ("config",), projected) == before


def _attributes(source: str) -> set[str]:
    return {node.attr for node in ast.walk(ast.parse(source)) if isinstance(node, ast.Attribute)}


def _ignored_reads(sources: dict[str, str]) -> dict[str, list[str]]:
    found = {name: sorted(_attributes(text) & set(IGNORED)) for name, text in sources.items()}
    return {name: tables for name, tables in found.items() if tables}


def test_no_asset_builder_reads_an_ignored_gate_table() -> None:
    """An ignored table that starts to matter would reuse a stale asset."""
    gate = PROJECT_ROOT / "build_system/builder/gate"
    image = PROJECT_ROOT / "build_system/builder/image"
    paths = [*(gate / f"{name}.py" for name in ASSET_BUILDERS), *image.glob("*.py")]
    assert not _ignored_reads({path.name: path.read_text(encoding="utf-8") for path in paths})
    assert _ignored_reads({"planted": "value = config.functional.assets_dir"}) == {
        "planted": ["functional"]
    }


def test_nothing_that_ships_in_an_asset_reads_the_gate_configuration() -> None:
    """The guest, its images and its Rust sources take no value from the gate."""
    readers = []
    for relative in CONFIG.assets.identity_roots:
        root = PROJECT_ROOT / relative
        if relative == "config" or relative.startswith("build_system/"):
            continue
        for path in assetidentity._files(root):
            relative_path = path.relative_to(PROJECT_ROOT)
            if "tests" in relative_path.parts or path.name == "tests.rs":
                continue
            if b"gate.toml" in path.read_bytes():
                readers.append(relative_path.as_posix())
    assert not readers


def test_every_ignored_table_exists() -> None:
    assert set(IGNORED) <= set(type(CONFIG).model_fields), "a stale name ignores nothing"
