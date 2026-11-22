"""The product SDK may use capsem; retired build-tool imports may not."""

from __future__ import annotations

import ast
from pathlib import Path

from citadel import test_python_project_boundary as boundary

SDK_RATIONALE = (
    "The capsem Python namespace now belongs to the gateway SDK. An import is "
    "SDK-owned only when its module and imported names exist in tracked SDK "
    "source; capsem.gate and other retired build-tool imports remain invalid."
)


def sdk_modules(root: Path, tracked: list[str]) -> dict[str, set[str]]:
    modules: dict[str, set[str]] = {}
    public: dict[str, set[str]] = {}
    model_groups: set[str] = set()
    prefix = "sdk/python/"
    for name in tracked:
        if not name.startswith(prefix + "capsem/") or not name.endswith(".py"):
            continue
        path = Path(name[len(prefix):]).with_suffix("")
        parts = path.parts[:-1] if path.name == "__init__" else path.parts
        module = ".".join(parts)
        exports = set()
        for node in ast.parse((root / name).read_text()).body:
            if isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef | ast.ClassDef):
                exports.add(node.name)
            elif isinstance(node, ast.ImportFrom | ast.Import):
                exports.update(alias.asname or alias.name for alias in node.names if alias.name != "*")
                if (
                    module == "capsem.models"
                    and isinstance(node, ast.ImportFrom)
                    and node.level == 1
                    and node.module
                    and any(alias.name == "*" for alias in node.names)
                ):
                    model_groups.add(f"{module}.{node.module}")
            elif isinstance(node, ast.Assign):
                names = {target.id for target in node.targets if isinstance(target, ast.Name)}
                exports.update(names)
                if "__all__" in names and isinstance(node.value, ast.List | ast.Tuple):
                    public[module] = {
                        item.value for item in node.value.elts
                        if isinstance(item, ast.Constant) and isinstance(item.value, str)
                    }
            elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
                exports.add(node.target.id)
        modules[module] = exports
    for group in model_groups:
        modules["capsem.models"].update(public.get(group, set()) & modules.get(group, set()))
    return modules


def unowned_imports(source: str, modules: dict[str, set[str]]) -> list[str]:
    missing = []
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.Import):
            missing.extend(alias.name for alias in node.names
                           if (alias.name == "capsem" or alias.name.startswith("capsem."))
                           and alias.name not in modules)
        elif isinstance(node, ast.ImportFrom) and node.level == 0:
            module = node.module or ""
            if module == "capsem" or module.startswith("capsem."):
                for alias in node.names:
                    if alias.name not in modules.get(module, set()) and f"{module}.{alias.name}" not in modules:
                        missing.append(f"{module}.{alias.name}")
    return missing


def test_sdk_ownership_does_not_revive_build_tool_imports(tmp_path: Path) -> None:
    files = {
        "sdk/python/capsem/__init__.py": "from .hypervisor import Hypervisor\n",
        "sdk/python/capsem/hypervisor.py": "class Hypervisor: pass\n",
        "sdk/python/capsem/models/__init__.py": "from .status import Status as Status\n",
        "sdk/python/capsem/models/status.py": "class Status: pass\n",
        "consumer.py": "from capsem import Hypervisor\nfrom capsem.models import Status\n",
    }
    for name, source in files.items():
        path = tmp_path / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source)
    modules = sdk_modules(tmp_path, list(files))
    assert unowned_imports(files["consumer.py"], modules) == [], SDK_RATIONALE
    for source in ("from capsem import gate", "import capsem.gate", "from capsem.gate import main",
                   "from capsem.models import Missing", "from capsem import *"):
        assert unowned_imports(source, modules), SDK_RATIONALE
    count, _digest = boundary._old_import_inventory(tmp_path, list(files))
    assert count == 0, SDK_RATIONALE


def test_untracked_sdk_source_cannot_authorize_an_import(tmp_path: Path) -> None:
    assert unowned_imports("from capsem import Hypervisor", sdk_modules(tmp_path, [])), SDK_RATIONALE


def test_model_group_owns_only_tracked_and_declared_exports(tmp_path: Path) -> None:
    files = {
        "sdk/python/capsem/models/__init__.py": "from ._exports_0 import *\n",
        "sdk/python/capsem/models/_exports_0.py": (
            "from .status import Status\nfrom .internal import Internal\n"
            "__all__ = ['Status', 'Missing']\n"
        ),
        "sdk/python/capsem/models/status.py": "class Status: pass\n",
        "sdk/python/capsem/models/internal.py": "class Internal: pass\n",
    }
    for name, source in files.items():
        path = tmp_path / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source)
    modules = sdk_modules(tmp_path, list(files))
    assert unowned_imports("from capsem.models import Status", modules) == []
    assert unowned_imports("from capsem.models import Missing, Internal", modules) == [
        "capsem.models.Missing",
        "capsem.models.Internal",
    ]
