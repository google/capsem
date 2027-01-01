"""Two runners divide `test-glowup` by architecture and lose none of it.

One runner built both Linux packages in a row, 65 of its 103 minutes, though
neither build reads the other. Each half names what it builds relative to its
own machine, so an architecture added later cannot fall between them.
"""

from __future__ import annotations

import shutil
from pathlib import Path

import pytest
from capsem_builder.gate import config as gate_config
from capsem_builder.gate import hostpackage
from capsem_builder.gate.errors import GateError
from capsem_builder.gate.qualification import BinaryQualification
from helpers.gate import gate_plan, plan_ancestors

ROOT = Path(__file__).resolve().parents[3]
CONFIG = gate_config.load(ROOT)
NATIVE = CONFIG.host_arch().name
FOREIGN = tuple(name for name in CONFIG.architectures if name != NATIVE)


def _plan(packages: str | None = None):
    return gate_plan("test-glowup", args=(("packages", packages),))


def _commands(plan) -> dict[str, list[str]]:
    return {step.label: step.render() for step in plan.steps}


def _built(plan) -> set[str]:
    return {name for name in CONFIG.architectures if f"package.{name}.build" in plan.labels}


def test_the_halves_run_every_step_of_the_undivided_proof() -> None:
    whole, native, foreign = (_commands(_plan(half)) for half in (None, "native", "foreign"))
    assert set(whole) == set(native) | set(foreign)
    for half in (native, foreign):
        for label, commands in half.items():
            # The inventory names the packages it describes, so it alone differs.
            if label != "glowup.host-sbom":
                assert commands == whole[label], label


def test_every_architecture_is_built_by_exactly_one_half() -> None:
    assert _built(_plan()) == set(CONFIG.architectures)
    assert _built(_plan("native")) == {NATIVE}
    assert _built(_plan("foreign")) == set(FOREIGN)


def test_only_the_native_half_installs_and_it_installs_what_it_built() -> None:
    native, foreign = _plan("native"), _plan("foreign")
    assert f"package.{NATIVE}.build" in plan_ancestors(native, "glowup.install")
    assert "glowup.install" not in foreign.labels
    assert "artifacts.build-chain" not in foreign.labels


@pytest.mark.parametrize("half", ["native", "foreign"])
def test_each_half_inventories_the_packages_it_built(half: str) -> None:
    plan = _plan(half)
    built = _built(plan)
    assert {f"package.{name}.build" for name in built} <= plan_ancestors(plan, "glowup.host-sbom")
    described = "\n".join(plan.step_named("glowup.host-sbom").render())
    assert all((name in described) == (name in built) for name in CONFIG.architectures)


def test_a_pulled_package_is_not_divided() -> None:
    pulled = BinaryQualification(package="some.deb", bin_dir="bin", input_dir="inputs")
    with pytest.raises(GateError, match="--packages"):
        gate_plan("test-glowup", qualification=pulled, args=(("packages", "native"),))


def test_the_inventory_refuses_any_package_but_the_ones_its_half_built(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr(hostpackage.host, "on_macos", lambda: False)
    (tmp_path / CONFIG.versions.cargo_manifest).write_text('[workspace.package]\nversion = "1.2.3"\n')
    (tmp_path / "config").mkdir()
    shutil.copy(ROOT / "config/gate.toml", tmp_path / "config/gate.toml")
    config = CONFIG.model_copy(update={"root": tmp_path})
    packages = config.path(config.outputs.packages)
    packages.mkdir(parents=True)
    native, everything = (CONFIG.host_arch(),), tuple(CONFIG.architectures.values())

    def build(arch) -> str:
        package = packages / f"Capsem_1.2.3_{arch.dpkg}.deb"
        package.write_bytes(b"deb")
        return str(package)

    with pytest.raises(GateError, match="Linux packages"):
        hostpackage.artifacts(config, native)
    assert build(native[0]) in hostpackage.artifacts(config, native)
    with pytest.raises(GateError, match="Linux packages"):
        hostpackage.artifacts(config, everything)
    for name in FOREIGN:
        build(CONFIG.arch(name))
    assert len(hostpackage.artifacts(config, everything)) == len(everything)
    with pytest.raises(GateError, match="Linux packages"):
        hostpackage.artifacts(config, native)
