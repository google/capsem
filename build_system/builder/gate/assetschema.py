"""Typed boot-asset and evidence authority from ``config/gate.toml``."""

from __future__ import annotations

from typing import Literal

from pydantic import model_validator

from ..policy.dockerpolicy import ContainerNetwork
from .configschema import Strict


class ArtifactsConfig(Strict):
    """The three files a bootable per-architecture asset tree is made of."""

    kernel: str
    initrd: str
    rootfs: str

    @property
    def bootable(self) -> tuple[str, ...]:
        """What must exist for a tree to boot, in build order."""
        return (self.kernel, self.initrd, self.rootfs)


class AssetsConfig(Strict):
    test_root: str
    #: Every checkout path a built asset can depend on. Wider than strictly
    #: necessary on purpose: over-hashing costs a rebuild, under-hashing ships
    #: a stale rootfs in a run that stays green.
    identity_roots: tuple[str, ...]
    #: Top-level `config/gate.toml` tables no asset builder reads. Every other
    #: table, including one added later, stays part of the identity.
    identity_ignored_gate_tables: tuple[str, ...]
    #: The identity roots whose change is refused without `--slow`: toolchain,
    #: dependency locks and builder images, where a change is usually an
    #: accident and a rebuild is the most expensive thing the gate does.
    #: Source crates stay out: their rebuild is the only way to test them.
    expensive_inputs: tuple[str, ...]
    lane_receipt: str
    #: Recorded beside the host asset tree after its last image build: the
    #: identity plus per-input digests, so a later run can say which inputs
    #: made the tree stale instead of only that it is.
    host_identity_record: str
    #: How many changed inputs a stale-asset note names before "and N more".
    host_identity_changed_inputs_shown: int
    evidence_artifacts: tuple[str, ...]
    obom_artifact: str
    failure_tail_lines: int
    shell_proof_timeout_seconds: int
    run_dir_template: str
    admin_command: tuple[str, ...]
    capsem_binary: str
    hash_assets_script: str
    shell_proof_script: str
    container_cleanup_script: str
    cross_platform_probe_command: str
    cross_platform_probe_network: Literal[ContainerNetwork.NONE]
    merged_assets_dir: str
    proof_home_dir: str
    failure_evidence_dir: str
    current_link: str
    evidence_suffixes: tuple[str, ...]
    evidence_prune_dirs: tuple[str, ...]

    @model_validator(mode="after")
    def _expensive_inputs_are_identity_roots(self) -> AssetsConfig:
        """A refusal can only name inputs the identity already digests."""
        outside = [
            path
            for path in self.expensive_inputs
            if not any(
                path == root or path.startswith(root.rstrip("/") + "/")
                for root in self.identity_roots
            )
        ]
        if outside:
            raise ValueError(f"expensive_inputs must lie under identity_roots; outside: {outside}")
        return self

    def is_expensive(self, path: str) -> bool:
        """Whether a changed checkout-relative input is refused without `--slow`."""
        return any(
            path == root or path.startswith(root.rstrip("/") + "/")
            for root in self.expensive_inputs
        )

    @model_validator(mode="after")
    def semantic_evidence_is_declared(self) -> AssetsConfig:
        if self.obom_artifact not in self.evidence_artifacts:
            raise ValueError("assets.obom_artifact must be one of assets.evidence_artifacts")
        return self
