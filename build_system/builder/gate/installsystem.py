"""The operating system the installed-package proof runs on."""

from __future__ import annotations

from .config import GateConfig
from .errors import GateError
from .platformschema import LinuxDistribution


def system(config: GateConfig) -> LinuxDistribution:
    """The Ubuntu release the installed proof runs on.

    An upgrade proof installs the previous release first, so a system that
    release refuses can never reach the package under test.
    """
    version = config.install.builder.system_version
    found = next(
        (
            distribution
            for distribution in config.platforms.linux.distributions
            if (distribution.name, distribution.version) == ("Ubuntu", version)
        ),
        None,
    )
    if found is None:
        raise GateError(f"install system {version!r} names no configured Ubuntu release")
    transition = config.modules.transition
    floor = tuple(int(part) for part in transition.oldest_upgradable_glibc.split("."))
    if found.libc_version() < floor:
        raise GateError(
            f"install system {found.label()} has {found.libc} and cannot run "
            f"{transition.oldest_upgradable}, which needs glibc {transition.oldest_upgradable_glibc}"
        )
    return found
