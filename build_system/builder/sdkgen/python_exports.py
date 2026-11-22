"""Render explicit, statically typed Python model re-exports."""

from __future__ import annotations

import re
from collections.abc import Iterator
from textwrap import wrap

IMPORT_WIDTH = 100
INVENTORY_WIDTH = 120


def _natural_key(name: str) -> tuple[str | int, ...]:
    return tuple(int(part) if index % 2 else part for index, part in enumerate(re.split(r"([0-9]+)", name)))


def _import_statement(module: str, names: list[str]) -> str:
    return f"from .{module} import {', '.join(names)}"


def _groups(names: list[str]) -> Iterator[tuple[str, list[str]]]:
    index = 0
    module = f"_part{index:03}"
    group: list[str] = []
    for name in names:
        if group and len(_import_statement(module, [*group, name])) > IMPORT_WIDTH:
            yield module, group
            index += 1
            module = f"_part{index:03}"
            group = []
        group.append(name)
    if group:
        yield module, group


def _inventory(names: list[str]) -> str:
    entries = " ".join(f"{name!r}," for name in names)
    rows = wrap(entries, width=INVENTORY_WIDTH - 4, break_long_words=False, break_on_hyphens=False)
    return "__all__ = [\n" + "".join(f"    {row}\n" for row in rows) + "]\n"


def render_exports(exports: dict[str, str]) -> dict[str, str]:
    """Render the package index from explicit imports and a shared public inventory."""
    names = sorted(exports, key=_natural_key)
    files = {}
    public = []
    for module, group in _groups(names):
        imports = "\n".join(sorted((exports[name] for name in group), key=_natural_key))
        files[f"{module}.py"] = f"{imports}\n\n{_inventory(group)}"
        statement = _import_statement(module, sorted(group, key=lambda name: _natural_key(name.casefold())))
        if len(statement) > IMPORT_WIDTH:
            # A single long schema name needs a parenthesized import.
            statement = f"from .{module} import (\n    {group[0]},\n)"
        public.append(statement)
    files["__init__.py"] = "\n".join(public) + "\n\n" + _inventory(names)
    return files
