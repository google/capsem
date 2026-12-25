"""Prove a release that deliberately does not upgrade its predecessor.

0.8.0 refuses to install over the data of an earlier version. The public
release before it still offers the update, so what a release has to prove is
what those users meet: the refusal changes nothing and leaves the old release
running, it says what to do, and doing it installs the candidate.
"""

from __future__ import annotations

import shlex
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

from capsem_builder.gate import config as gate_config

from .release_update_audit import TransitionEvidenceError, load_update_audit

REQUEST = "build_system/packaging/shared/install-manifest-request.sh"
INSTRUCTION = "run `capsem uninstall`"


@dataclass(frozen=True)
class Release:
    """One side of the break, as its package and served manifest."""

    version: str
    package: Path
    manifest: Path
    manifest_url: str

    def hand_over_manifest(self) -> str:
        """What the public installer leaves for the package's own scripts.

        They would otherwise download it, and this container is sealed. A
        refused upgrade reruns the old package's scripts to restore it.
        """
        request = (REQUEST, "write", str(self.manifest), self.manifest_url)
        return shlex.join(("bash", *request))


def _version(value: str) -> tuple[int, ...]:
    try:
        return tuple(int(part) for part in value.split("-", 1)[0].split("."))
    except ValueError as error:
        raise SystemExit(f"release version is not numeric: {value}") from error


def refuses_upgrade_from(root: Path, version: str) -> bool:
    """Whether the candidate is declared not to install over `version`."""
    oldest = gate_config.load(root).modules.transition.oldest_upgradable
    return _version(version) < _version(oldest)


def validate_refusal(
    rows: list[dict[str, object]], *, digest: str, old_version: str, new_version: str
) -> dict[str, object]:
    """The product fetched this candidate, tried its package, and kept the old one."""
    if not any(
        row.get("event") == "release_candidate_fetched"
        and row.get("candidate_manifest_sha256") == digest
        for row in rows
    ):
        raise TransitionEvidenceError("the predecessor never fetched the refused candidate")
    failed = [
        row
        for row in rows
        if row.get("event") == "binary_update_failed"
        and (row.get("old_version"), row.get("new_version")) == (old_version, new_version)
    ]
    if len(failed) != 1:
        raise TransitionEvidenceError(
            f"expected one refused {old_version} to {new_version} package, found {len(failed)}"
        )
    # The restored predecessor registers its own manifest again; only this
    # candidate's manifest, or any package that completed, is an activation.
    activated = sorted(
        str(row.get("event"))
        for row in rows
        if row.get("event") == "binary_update_complete"
        or (
            row.get("event") in {"release_candidate_activated", "asset_update_complete"}
            and row.get("candidate_manifest_sha256") == digest
        )
    )
    if activated:
        raise TransitionEvidenceError(f"a refused candidate was activated: {activated}")
    return {
        "schema": "capsem.release_clean_break.v1",
        "old_version": old_version,
        "new_version": new_version,
        "candidate_manifest_sha256": digest,
        "refused": True,
        "preserved_previous": True,
        "installed_after_uninstall": True,
    }


def _refusal_script(*, probes: str, apply: str, before: Release, after: Release) -> str:
    deb = shlex.quote(str(after.package))
    kept = shlex.quote(f"installed {before.version}")
    return f"""
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive
{probes}
systemctl --user start capsem.service
wait_for_service
manifest_before=$(sha256sum "$CAPSEM_HOME_DIR/assets/manifest.json")
runtime_before=$(installed_runtime_digest)
{apply}
{before.hand_over_manifest()}
if sudo apt-get install --yes {deb} > "$EVIDENCE_DIR/refused-install.log" 2>&1; then
  echo "FATAL: the candidate installed over data it declares incompatible" >&2
  exit 1
fi
grep -F {shlex.quote(INSTRUCTION)} "$EVIDENCE_DIR/refused-install.log"
test "$(sha256sum "$CAPSEM_HOME_DIR/assets/manifest.json")" = "$manifest_before"
test "$(installed_runtime_digest)" = "$runtime_before"
dpkg-query -W -f='${{db:Status-Status}} ${{Version}}' capsem | grep -Fx {kept}
systemctl --user restart capsem.service
wait_for_service
"""


def _reinstall_script(*, probes: str, after: Release) -> str:
    return f"""
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive
{probes}
"$CAPSEM_BIN" uninstall --yes
test ! -e "$CAPSEM_HOME_DIR/sessions"
{after.hand_over_manifest()}
sudo apt-get install --yes {shlex.quote(str(after.package))}
dpkg-query -W -f='${{db:Status-Status}} ${{Version}}' capsem \
  | grep -Fx {shlex.quote(f"installed {after.version}")}
"""


def prove(
    run: Callable[[list[str]], object],
    *,
    probes: str,
    apply: str,
    marker: Path,
    digest: str,
    before: Release,
    after: Release,
) -> dict[str, object]:
    """Refuse, stay exactly as before, then follow the printed instruction."""
    run(["bash", "-lc", _refusal_script(
        probes=probes, apply=apply, before=before, after=after
    )])
    # Read before the uninstall, which deletes the audit with everything else.
    rows = load_update_audit(
        Path.home() / ".capsem" / "logs" / "update.log",
        after_line=int(marker.read_text(encoding="utf-8").strip()),
    )
    try:
        verdict = validate_refusal(
            rows, digest=digest, old_version=before.version, new_version=after.version
        )
    except TransitionEvidenceError as error:
        raise SystemExit(f"predecessor refusal is unproved: {error}") from error
    run(["bash", "-lc", _reinstall_script(probes=probes, after=after)])
    return verdict
