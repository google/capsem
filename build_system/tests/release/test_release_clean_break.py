"""A release that does not upgrade its predecessor says so and proves it."""

from __future__ import annotations

from pathlib import Path

import pytest
from capsem_builder.gate import config as gate_config
from capsem_builder.gate.versions import workspace_version
from capsem_builder.release.tools import release_clean_break as clean_break
from capsem_builder.release.tools.release_update_audit import TransitionEvidenceError

ROOT = Path(__file__).resolve().parents[3]
DIGEST = "a" * 64
FETCHED = {"event": "release_candidate_fetched", "candidate_manifest_sha256": DIGEST}
FAILED = {"event": "binary_update_failed", "old_version": "0.7.2", "new_version": "0.8.0"}


def _validate(rows):
    return clean_break.validate_refusal(
        rows, digest=DIGEST, old_version="0.7.2", new_version="0.8.0"
    )


@pytest.mark.parametrize(
    ("version", "refused"),
    [("0.7.2", True), ("0.7.10", True), ("0.8.0", False), ("0.8.1", False), ("0.10.0", False)],
)
def test_the_declared_floor_decides_which_predecessors_are_refused(version, refused) -> None:
    assert clean_break.refuses_upgrade_from(ROOT, version) is refused


def test_a_release_installs_over_itself() -> None:
    # A floor above the workspace version would excuse every future upgrade.
    assert not clean_break.refuses_upgrade_from(ROOT, workspace_version(ROOT))


def test_the_instruction_is_the_one_the_package_prints() -> None:
    source = (ROOT / "crates/capsem-ledger/src/preinstall.rs").read_text(encoding="utf-8")
    assert clean_break.INSTRUCTION in source
    assert gate_config.load(ROOT).modules.transition.oldest_upgradable in source


def test_a_refusal_needs_the_fetch_the_failed_package_and_nothing_activated() -> None:
    assert _validate([FETCHED, FAILED])["refused"] is True
    # dpkg restores the old package, which registers its own manifest again.
    restored = {"event": "asset_update_complete", "candidate_manifest_sha256": "c" * 64}
    assert _validate([FETCHED, FAILED, restored])["refused"] is True
    for rows, message in (
        ([FAILED], "never fetched"),
        ([{**FETCHED, "candidate_manifest_sha256": "b" * 64}, FAILED], "never fetched"),
        ([FETCHED], "found 0"),
        ([FETCHED, {**FAILED, "new_version": "0.8.1"}], "found 0"),
        ([FETCHED, FAILED, {**FETCHED, "event": "asset_update_complete"}], "was activated"),
        ([FETCHED, FAILED, {"event": "binary_update_complete"}], "was activated"),
    ):
        with pytest.raises(TransitionEvidenceError, match=message):
            _validate(rows)
