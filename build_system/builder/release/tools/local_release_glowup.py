"""Hermetic exact-byte glow-up through capsem-admin and the public installer."""

from __future__ import annotations

import argparse
import copy
import errno
import functools
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, replace
from pathlib import Path
from typing import cast
from urllib.parse import ParseResult, unquote, urljoin, urlparse

from capsem_builder.gate import config as gate_config
from capsem_builder.gate.releaseauthoring import author_native_candidate
from capsem_builder.gate.sourcecommit import SourceCommit

from ... import crypto as hashlib
from . import release_clean_break as clean_break
from . import release_installed_apply as installed_apply
from . import release_installed_probe as installed_probe
from . import repository_root
from .fetch_release_artifacts import fetch_release_inputs
from .marketing_install_surface import validate_checked_in_marketing_install_surface
from .package_payload import deb_field
from .release_first_release import (
    activates_first_runtime,
    classify_pairing_inputs,
    resolve_public_before_package,
    verify_candidate_runtime_publication,
)
from .release_fixture_server import FIXTURE_TLS_DIR_ENV, ReleaseFixtureTLS, serve_release_root
from .release_glowup import (
    ArtifactIdentity,
    PairingIdentity,
    TransitionKind,
    artifact_identity_from_manifest_package,
    assert_manifest_artifact,
    build_report,
    build_transition_evidence,
    explicit_channel_switch_args,
    tamper_runtime_artifact_digest,
    validate_installed_evidence,
    validate_pairing_inputs,
)
from .release_inputs import (
    load_verified_release_inputs,
    safe_relative,
    verify_payload,
)
from .release_pairing_baseline import channel_catalog, exact_channel_catalog
from .release_transition import validate_transition_verdict
from .staging_fixture_tunnel import PREVIEW_PROXY, immutable_preview_base, preview_base

PROJECT_ROOT = repository_root()


@dataclass(frozen=True)
class ExactReleasePairing:
    channel: str
    baseline_channel: str
    transition: TransitionKind
    #: Absent for a first release: no predecessor to identify or to boot.
    before: PairingIdentity | None
    after: PairingIdentity
    before_manifest: Path
    after_manifest: Path
    before_package: Path | None
    after_package: Path
    before_release_inputs: Path
    after_release_inputs: Path


@dataclass(frozen=True)
class ExactReleaseTransport:
    before_manifest: Path
    after_manifest: Path
    current_manifest: Path
    channel_catalog: Path
    current_manifest_url: str
    before_manifest_url: str
    #: The polling URL's path, so the channel catalog and the check that reads
    #: it back cannot disagree about where the manifest is served.
    current_manifest_route: str
    channel_catalog_url: str
    #: Absent for a first release, whose public-before graph serves no package.
    before_package: Path | None
    after_package: Path
    preview: str | None = None

    def rejection_source(self, scenario: str) -> str:
        if self.preview is None:
            return self.current_manifest_url
        channel_route = self.current_manifest_route.removeprefix("/transitions")
        return f"{self.preview}/{scenario}{channel_route}"


@dataclass(frozen=True)
class ExactInstalledGlowupEvidence:
    fresh_transition: Path
    fresh_installed: Path
    fresh_doctor: Path
    fresh_winterfell: Path
    candidate_installed: Path
    candidate_doctor: Path
    candidate_winterfell: Path
    candidate_transition: Path
    tamper_rejection: Path
    incompatible_rejection: Path
    preserved_installed: Path
    preserved_doctor: Path
    preserved_winterfell: Path
    fresh_uses_after: bool = False
    candidate_apply: Path | None = None
    channel_roundtrip: tuple[dict[str, object], ...] = ()
    corporate_channel_lock: Path | None = None
    manifest_digest_rejection: dict[str, str] | None = None
    predecessor_refusal: dict[str, object] | None = None


@dataclass(frozen=True)
class AdversarialExactCandidates:
    tampered_manifest: Path
    incompatible_manifest: Path


def _environment_path(name: str) -> Path | None:
    return Path(value) if (value := _environment_value(name)) else None


def _environment_value(name: str) -> str | None:
    return (os.environ.get(name) or "").strip() or None


def main(argv: list[str] | None = None) -> int:
    config = gate_config.load(PROJECT_ROOT)
    qualified_source_commit = config.environment.qualified_source_commit
    parser = argparse.ArgumentParser()
    parser.add_argument("--input-deb", required=True, type=Path)
    parser.add_argument(
        "--source-commit",
        type=SourceCommit,
        default=os.environ.get(qualified_source_commit) or None,
    )
    parser.add_argument("--bin-dir", type=Path)
    parser.add_argument("--assets-dir", type=Path)
    parser.add_argument(
        "--install-script", default=PROJECT_ROOT / "web/marketing/public/install.sh", type=Path
    )
    parser.add_argument(
        "--work-dir", default=PROJECT_ROOT / "cache/target/release/staging/local-glowup", type=Path
    )
    parser.add_argument("--evidence-dir", type=Path)
    parser.add_argument(
        "--prepare-preview",
        type=Path,
        help="Stage an exact pairing for an HTTPS preview and a sealed loopback artifact server.",
    )
    parser.add_argument(
        "--preview-url",
        help="Set the exact HTTPS preview path when preparing a pairing.",
    )
    parser.add_argument(
        "--verify-preview",
        action="store_true",
        help="Check the deployed preview against the prepared catalog and manifest bytes.",
    )
    parser.add_argument(
        "--replay-preview",
        action="store_true",
        help="Use the verified preview in the native installed transition proof.",
    )
    parser.add_argument("--skip-install", action="store_true")
    parser.add_argument(
        "--stage-install-inputs",
        type=Path,
        help="Capture the generated stable and nightly runtime inputs for an installed CI proof.",
    )
    parser.add_argument(
        "--package-ready",
        action="store_true",
        help="Use an already repacked publishable package without rebuilding it.",
    )
    parser.add_argument(
        "--release-channel",
        choices=("stable", "nightly"),
        default=_environment_value("CAPSEM_RELEASE_CHANNEL"),
    )
    parser.add_argument(
        "--release-baseline-channel",
        choices=("stable", "nightly"),
        default=_environment_value("CAPSEM_RELEASE_BASELINE_CHANNEL"),
    )
    parser.add_argument(
        "--release-transition",
        choices=(
            "auto",
            TransitionKind.FRESH_INSTALL.value,
            TransitionKind.BINARY_ONLY.value,
            TransitionKind.RUNTIME_ONLY.value,
            TransitionKind.RUNTIME_THEN_BINARY.value,
        ),
        default=_environment_value("CAPSEM_RELEASE_TRANSITION"),
    )
    parser.add_argument(
        "--before-manifest",
        type=Path,
        default=_environment_path("CAPSEM_RELEASE_BEFORE_MANIFEST"),
    )
    parser.add_argument(
        "--after-manifest",
        type=Path,
        default=_environment_path("CAPSEM_RELEASE_AFTER_MANIFEST"),
    )
    parser.add_argument(
        "--before-package",
        type=Path,
        default=_environment_path("CAPSEM_RELEASE_BEFORE_PACKAGE"),
    )
    parser.add_argument(
        "--before-release-inputs",
        type=Path,
        default=_environment_path("CAPSEM_RELEASE_BEFORE_INPUTS"),
    )
    parser.add_argument(
        "--after-release-inputs",
        type=Path,
        default=_environment_path("CAPSEM_RELEASE_AFTER_INPUTS"),
    )
    parser.add_argument(
        "--candidate-runtime-publication",
        type=Path,
        default=_environment_path("CAPSEM_RELEASE_CANDIDATE_RUNTIME_PUBLICATION"),
    )
    parser.add_argument(
        "--publication-base",
        default=_environment_value("CAPSEM_RELEASE_PUBLICATION_BASE"),
    )
    args = parser.parse_args(argv)
    if args.stage_install_inputs is not None and (
        not args.package_ready or not args.skip_install or args.prepare_preview or args.replay_preview
    ):
        parser.error("--stage-install-inputs requires --package-ready --skip-install in glow-up mode")
    if args.replay_preview:
        if (
            args.prepare_preview is not None
            or args.verify_preview
            or args.skip_install
            or args.preview_url is None
            or args.evidence_dir is None
            or args.source_commit is None
        ):
            parser.error("--replay-preview requires --preview-url, --evidence-dir and --source-commit")
        pairing = validate_exact_release_pairing(args)
        if pairing is None:
            parser.error("--replay-preview requires an exact release pairing")
        return replay_exact_release_preview(args, pairing)
    if args.prepare_preview is None and (args.preview_url is not None or args.verify_preview):
        parser.error("--preview-url and --verify-preview require --prepare-preview")
    if args.prepare_preview is not None:
        if args.preview_url is None:
            parser.error("--prepare-preview requires --preview-url")
        pairing = validate_exact_release_pairing(args)
        if pairing is None:
            parser.error("--prepare-preview requires an exact release pairing")
        stage_exact_release_preview(
            pairing,
            output=args.prepare_preview,
            architecture=deb_arch(args.input_deb),
            preview_url=args.preview_url,
        )
        if args.verify_preview:
            verify_exact_release_preview(args.prepare_preview / "publisher", args.preview_url)
        return 0

    for required in ("bin_dir", "assets_dir", "evidence_dir"):
        if getattr(args, required) is None:
            parser.error(f"--{required.replace('_', '-')} is required for glow-up")
    validate_checked_in_marketing_install_surface(PROJECT_ROOT)
    if args.source_commit is None:
        raise SystemExit(
            "no source commit: pass --source-commit, or run under a gate that "
            f"exports {qualified_source_commit}. This authors release "
            "provenance and will not resolve one from whatever tree it is in."
        )
    fixture = ReleaseFixtureTLS.from_environment() if not args.skip_install else None
    if not args.skip_install and fixture is None:
        raise SystemExit(
            f"installed release glow-up requires a trusted HTTPS fixture via {FIXTURE_TLS_DIR_ENV}"
        )
    args.evidence_dir.mkdir(parents=True, exist_ok=True)
    (args.evidence_dir / "started.json").write_text(
        json.dumps({"schema": "capsem.glowup.run.v1", "package": args.input_deb.name}) + "\n",
        encoding="utf-8",
    )
    exact_pairing = validate_exact_release_pairing(args)
    if args.work_dir.exists():
        shutil.rmtree(args.work_dir)
    args.work_dir.mkdir(parents=True)
    dist = args.work_dir / "dist"
    artifacts = args.work_dir / "artifacts"
    manifests = args.work_dir / "manifests"
    for path in (dist, artifacts, manifests):
        path.mkdir(parents=True)
    report_disk_capacity(args.work_dir, "local release glow-up start")

    stable_version = nightly_version = deb_version(args.input_deb)
    arch = deb_arch(args.input_deb)
    admin = args.bin_dir / "capsem-admin"
    source_commit = args.source_commit
    if not admin.is_file() or not os.access(admin, os.X_OK):
        raise SystemExit(f"local release glow-up requires executable {admin}")

    with local_release_server(dist, tls=fixture) as base_url:
        exact_transport: ExactReleaseTransport | None = None
        if exact_pairing is not None:
            exact_transport = stage_exact_release_transport(
                exact_pairing,
                dist=dist,
                base_url=base_url,
            )
        stable_manifest_url = f"{base_url}/assets/stable/manifest.json"
        nightly_manifest_url = f"{base_url}/assets/nightly/manifest.json"
        stable_download_base = f"{base_url}/releases/download/stable"
        nightly_download_base = f"{base_url}/releases/download/nightly"
        stable_deb = (
            artifacts / "stable" / f"v{stable_version}" / f"Capsem_{stable_version}_{arch}.deb"
        )
        nightly_deb = (
            artifacts / "nightly" / f"v{nightly_version}" / f"Capsem_{nightly_version}_{arch}.deb"
        )
        stable_sbom = artifacts / "stable" / f"v{stable_version}" / "capsem-sbom.spdx.json"
        nightly_sbom = artifacts / "nightly" / f"v{nightly_version}" / "capsem-sbom.spdx.json"

        if args.package_ready:
            stage_package_ready_artifact(args.input_deb, stable_deb)
            stage_package_ready_artifact(args.input_deb, nightly_deb)
        else:
            repack_deb(
                args.input_deb,
                stable_deb,
                args.bin_dir,
                args.assets_dir,
                stable_manifest_url,
            )
            repack_deb(
                args.input_deb,
                nightly_deb,
                args.bin_dir,
                args.assets_dir,
                nightly_manifest_url,
            )
        generate_sbom(stable_sbom, stable_deb)
        generate_sbom(nightly_sbom, nightly_deb)

        copy_artifact_tree(
            stable_deb,
            dist / "releases" / "download" / "stable" / f"v{stable_version}" / stable_deb.name,
        )
        copy_artifact_tree(
            stable_sbom,
            dist / "releases" / "download" / "stable" / f"v{stable_version}" / stable_sbom.name,
        )
        copy_artifact_tree(
            nightly_deb,
            dist / "releases" / "download" / "nightly" / f"v{nightly_version}" / nightly_deb.name,
        )
        copy_artifact_tree(
            nightly_sbom,
            dist / "releases" / "download" / "nightly" / f"v{nightly_version}" / nightly_sbom.name,
        )

        stable_manifest = manifests / "stable-assets-manifest.json"
        nightly_manifest = manifests / "nightly-assets-manifest.json"
        clone_manifest_for_channel(
            args.assets_dir / "manifest.json",
            stable_manifest,
            "stable",
        )
        report_disk_capacity(args.work_dir, "before immutable VM blob staging")
        stage_manifest_artifacts(stable_manifest, args.assets_dir, dist, base_url)
        # Project nightly from the staged single-architecture stable manifest.
        clone_manifest_for_channel(stable_manifest, nightly_manifest, "nightly")
        author_candidate = functools.partial(
            author_native_candidate,
            runner=run,
            admin=admin,
            assets_dir=args.assets_dir,
            source_commit=source_commit,
            asset_source_base=f"{base_url}/assets/releases/{{asset_version}}",
            dist=dist,
            manifest_version=config.install.manifest_version,
        )
        stable_channel_manifest = author_candidate(
            stable_manifest,
            channel="stable",
            version=stable_version,
            artifacts=(stable_deb, stable_sbom),
            release_environment=config.environment.release_site.runtime(url=stable_download_base),
            graph_manifest=dist / "assets" / "stable" / config.install.manifest_name,
        )
        stable_channel_sha_before_nightly = file_sha256(stable_channel_manifest)
        stable_channel_packages_before_nightly = current_package_versions(stable_channel_manifest)
        author_candidate(
            nightly_manifest,
            channel="nightly",
            version=nightly_version,
            artifacts=(nightly_deb, nightly_sbom),
            release_environment=config.environment.release_site.runtime(url=nightly_download_base),
            graph_manifest=dist / "assets" / "nightly" / config.install.manifest_name,
        )
        if file_sha256(stable_channel_manifest) != stable_channel_sha_before_nightly:
            raise SystemExit("nightly channel build mutated stable manifest")
        if (
            current_package_versions(stable_channel_manifest)
            != stable_channel_packages_before_nightly
        ):
            raise SystemExit("nightly channel build mutated stable package records")

        install_script_url = f"{base_url}/install.sh"
        shutil.copy2(args.install_script, dist / "install.sh")
        corp_dir = dist / "corp"
        corp_dir.mkdir()
        corp_manifest = corp_dir / "manifest.json"
        shutil.copy2(stable_channel_manifest, corp_manifest)
        corp_manifest_url = f"{base_url}/corp/manifest.json"
        stable_artifact = check_generated_release(
            base_url,
            stable_manifest_url,
            stable_deb,
            dist,
            "stable",
            expected_version=stable_version,
            expected_architecture=arch,
        )
        nightly_artifact = check_generated_release(
            base_url,
            nightly_manifest_url,
            nightly_deb,
            dist,
            "nightly",
            expected_version=nightly_version,
            expected_architecture=arch,
        )
        if args.stage_install_inputs is not None:
            for channel, url in (("stable", stable_manifest_url), ("nightly", nightly_manifest_url)):
                fetch_release_inputs(
                    url,
                    "runtime",
                    args.stage_install_inputs / channel,
                    architecture=config.arch(arch).name,
                    cache_dir=args.stage_install_inputs / "input-cache",
                )
        if not args.skip_install:
            if exact_pairing is not None:
                if exact_transport is None:
                    raise SystemExit("exact release transport was not staged")
                exact_evidence = run_exact_installed_glowup(
                    pairing=exact_pairing,
                    transport=exact_transport,
                    install_script_url=install_script_url,
                    release_base_url=base_url,
                    evidence_dir=args.evidence_dir / "exact-transition-evidence",
                    source_commit=args.source_commit,
                )
                report = exact_glowup_report(exact_pairing, exact_transport, exact_evidence, base_url)
            else:
                evidence_path = args.evidence_dir / "installed-evidence.json"
                run_installed_glowup(
                    install_script_url=install_script_url,
                    release_base_url=base_url,
                    stable_manifest_url=stable_manifest_url,
                    nightly_manifest_url=nightly_manifest_url,
                    corp_manifest_url=corp_manifest_url,
                    package_version=stable_version,
                    stable_package=stable_deb,
                    nightly_package=nightly_deb,
                    package_architecture=arch,
                    packaged_identity=(
                        installed_probe.packaged_manifest_metadata(stable_deb)
                        if args.package_ready
                        else None
                    ),
                    evidence_out=evidence_path,
                )
                installed = json.loads(evidence_path.read_text(encoding="utf-8"))
                installed["package_receipt"] = True
                installed["binary_cohort"] = True
                report = build_report(
                    adapter="linux-docker-systemd",
                    artifact=nightly_artifact,
                    installed=installed,
                    capabilities={
                        "native_install": True,
                        "systemd": True,
                        "stable_nightly_round_trip": True,
                        "corporate_channel_lock": True,
                    },
                )
                report["adapter_evidence"] = {
                    "base_url": base_url,
                    "stable_manifest_url": stable_manifest_url,
                    "nightly_manifest_url": nightly_manifest_url,
                    "stable_artifact": stable_artifact.as_report(),
                }
            (args.evidence_dir / "report.json").write_text(
                json.dumps(report, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )

    print(
        "local release glow-up passed: "
        f"stable={stable_version} nightly={nightly_version} dist={dist}"
    )
    return 0


def exact_glowup_report(
    exact_pairing: ExactReleasePairing,
    exact_transport: ExactReleaseTransport,
    exact_evidence: ExactInstalledGlowupEvidence,
    base_url: str,
) -> dict[str, object]:
    installed = json.loads(
        exact_evidence.candidate_installed.read_text(encoding="utf-8")
    )
    installed["package_receipt"] = True
    installed["binary_cohort"] = True
    exact_artifact = artifact_identity_from_manifest_package(
        exact_pairing.after_manifest.read_bytes(),
        exact_pairing.after_package,
    )
    transitions = exact_installed_transition_rows(
        exact_pairing,
        exact_transport,
        exact_evidence,
    )
    expected_transitions = [TransitionKind.FRESH_INSTALL]
    if not exact_evidence.fresh_uses_after:
        expected_transitions.append(exact_pairing.transition)
    expected_transitions.append(TransitionKind.TAMPER_REJECTION)
    report = build_report(
        adapter="linux-docker-systemd",
        artifact=exact_artifact,
        installed=installed,
        capabilities={
            "native_install": True,
            "systemd": True,
            "service_owned_update": True,
            "full_doctor": True,
            "installed_winterfell": True,
        },
        transitions=transitions,
        expected_transitions=expected_transitions,
    )
    adapter_evidence: dict[str, object] = {
        "base_url": base_url,
        "release_pairing": {
            "kind": exact_pairing.transition.value,
            "before": (
                None
                if exact_pairing.before is None
                else exact_pairing.before.as_report()
            ),
            "after": exact_pairing.after.as_report(),
        },
        "polled_manifest_url": exact_transport.current_manifest_url,
        "channel_catalog_url": exact_transport.channel_catalog_url,
        "rejections": {
            "tampered_artifact": json.loads(
                exact_evidence.tamper_rejection.read_text(encoding="utf-8")
            ),
            "incompatible_runtime": json.loads(
                exact_evidence.incompatible_rejection.read_text(encoding="utf-8")
            ),
        },
    }
    if exact_evidence.channel_roundtrip:
        adapter_evidence["channel_roundtrip"] = list(exact_evidence.channel_roundtrip)
    if exact_evidence.corporate_channel_lock is not None:
        adapter_evidence["corporate_channel_lock"] = json.loads(
            exact_evidence.corporate_channel_lock.read_bytes()
        )
    if exact_evidence.candidate_apply is not None:
        adapter_evidence["explicit_apply"] = json.loads(
            exact_evidence.candidate_apply.read_text(encoding="utf-8")
        )
    if exact_evidence.manifest_digest_rejection is not None:
        adapter_evidence["manifest_digest_rejection"] = exact_evidence.manifest_digest_rejection
    if exact_evidence.predecessor_refusal is not None:
        adapter_evidence["predecessor_refusal"] = exact_evidence.predecessor_refusal
    report["adapter_evidence"] = adapter_evidence
    return report


def validate_exact_release_pairing(
    args: argparse.Namespace,
) -> ExactReleasePairing | None:
    """Fail closed when a release lane supplies an incomplete exact pairing."""
    # Cleared and absent values are the same; a partial exact pairing is illegal.
    core_fields = {
        "release_channel": args.release_channel or None,
        "release_baseline_channel": args.release_baseline_channel or None,
        "release_transition": args.release_transition or None,
        "before_manifest": args.before_manifest or None,
        "after_manifest": args.after_manifest or None,
        "before_release_inputs": args.before_release_inputs or None,
        "after_release_inputs": args.after_release_inputs or None,
    }
    publication_fields = {
        "candidate_runtime_publication": args.candidate_runtime_publication or None,
        "publication_base": args.publication_base or None,
    }
    if not any(
        value is not None for value in (*core_fields.values(), *publication_fields.values())
    ):
        return None
    missing = [name for name, value in core_fields.items() if value is None]
    if missing:
        raise SystemExit(
            "exact pairing requires release channel, baseline channel, transition, before/after "
            "manifests, and before/after release inputs; "
            f"missing={missing}"
        )

    channel = str(args.release_channel)
    baseline_channel = str(args.release_baseline_channel)
    before_manifest = Path(args.before_manifest)
    after_manifest = Path(args.after_manifest)
    before_release_inputs = Path(args.before_release_inputs)
    after_release_inputs = Path(args.after_release_inputs)
    before_manifest_bytes = before_manifest.read_bytes()
    after_manifest_bytes = after_manifest.read_bytes()
    before_report, _, _ = load_verified_release_inputs(before_release_inputs)
    after_report, _, _ = load_verified_release_inputs(after_release_inputs)
    if before_report.get("kind") != "runtime" or after_report.get("kind") != "runtime":
        raise SystemExit("exact pairing inputs must contain a verified runtime")
    if (before_release_inputs / "manifest.json").read_bytes() != before_manifest_bytes:
        raise SystemExit(
            "exact pairing before release inputs do not reproduce the public-before manifest"
        )
    if (after_release_inputs / "manifest.json").read_bytes() != after_manifest_bytes:
        raise SystemExit(
            "exact pairing after release inputs do not reproduce the candidate-after manifest"
        )

    before_package, before_artifact = resolve_public_before_package(
        supplied=args.before_package, before_manifest_bytes=before_manifest_bytes
    )
    after_artifact = artifact_identity_from_manifest_package(
        after_manifest_bytes,
        Path(args.input_deb),
    )
    if args.release_transition == "auto":
        transition = classify_pairing_inputs(
            channel=channel,
            baseline_channel=baseline_channel,
            before_manifest_bytes=before_manifest_bytes,
            after_manifest_bytes=after_manifest_bytes,
            before_artifact=before_artifact,
            after_artifact=after_artifact,
        )
    else:
        transition = TransitionKind(str(args.release_transition))

    # A runtime-only pairing exists to activate a staged publication, so it must
    # prove one; any other runtime-bearing pairing may, with both halves; a
    # pairing that stages no runtime may not name one.
    supplied = [name for name, value in publication_fields.items() if value is not None]
    if transition is TransitionKind.RUNTIME_ONLY and len(supplied) != len(publication_fields):
        missing_publication = sorted(set(publication_fields) - set(supplied))
        raise SystemExit(
            "exact runtime_only pairing requires a candidate publication and its base; "
            f"missing={missing_publication}"
        )
    if transition in {TransitionKind.FRESH_INSTALL, TransitionKind.BINARY_ONLY} and supplied:
        raise SystemExit(
            f"{transition.value} exact pairing cannot supply candidate runtime publication inputs"
        )
    if supplied and len(supplied) != len(publication_fields):
        raise SystemExit(
            "candidate runtime publication base and directory must be supplied together"
        )
    if supplied:
        verify_candidate_runtime_publication(
            after_manifest=after_manifest,
            publication_base=args.publication_base,
            release_dir=args.candidate_runtime_publication,
        )

    before, after = validate_pairing_inputs(
        kind=transition,
        channel=channel,
        baseline_channel=baseline_channel,
        before_manifest_bytes=before_manifest_bytes,
        after_manifest_bytes=after_manifest_bytes,
        before_artifact=before_artifact,
        after_artifact=after_artifact,
    )
    return ExactReleasePairing(
        channel=channel,
        baseline_channel=baseline_channel,
        transition=transition,
        before=before,
        after=after,
        before_manifest=before_manifest,
        after_manifest=after_manifest,
        before_package=before_package,
        after_package=Path(args.input_deb),
        before_release_inputs=before_release_inputs,
        after_release_inputs=after_release_inputs,
    )


def _rewrite_transport_urls(
    value: object,
    *,
    manifest_url: str,
    replacements: dict[str, str],
    reverse: dict[str, str],
    used: set[str],
) -> None:
    if isinstance(value, dict):
        fields = cast(dict[str, object], value)
        for key, child in fields.items():
            if key == "url" and isinstance(child, str):
                absolute = urljoin(manifest_url, child)
                replacement = replacements.get(absolute)
                if replacement is not None:
                    fields[key] = replacement
                    reverse[replacement] = child
                    used.add(absolute)
                    continue
            _rewrite_transport_urls(
                child,
                manifest_url=manifest_url,
                replacements=replacements,
                reverse=reverse,
                used=used,
            )
    elif isinstance(value, list):
        for child in value:
            _rewrite_transport_urls(
                child,
                manifest_url=manifest_url,
                replacements=replacements,
                reverse=reverse,
                used=used,
            )


def _restore_transport_urls(value: object, reverse: dict[str, str]) -> None:
    if isinstance(value, dict):
        fields = cast(dict[str, object], value)
        for key, child in fields.items():
            if key == "url" and isinstance(child, str) and child in reverse:
                fields[key] = reverse[child]
            else:
                _restore_transport_urls(child, reverse)
    elif isinstance(value, list):
        for child in value:
            _restore_transport_urls(child, reverse)


def _stage_exact_transport_release(
    *,
    label: str,
    manifest_path: Path,
    package_path: Path | None,
    release_inputs: Path,
    dist: Path,
    base_url: str,
) -> tuple[Path, Path | None]:
    manifest_bytes = manifest_path.read_bytes()
    authority = json.loads(manifest_bytes)
    if not isinstance(authority, dict):
        raise SystemExit(f"exact {label} manifest must be a JSON object")
    report, verified_manifest, _ = load_verified_release_inputs(release_inputs)
    if report.get("kind") != "runtime" or verified_manifest != authority:
        raise SystemExit(f"exact {label} release inputs do not reproduce their authority manifest")
    manifest_url = report.get("manifest_url")
    artifacts = report.get("artifacts")
    if not isinstance(manifest_url, str) or not isinstance(artifacts, list):
        raise SystemExit(f"exact {label} release input report is malformed")

    root = dist / "transitions" / label
    replacements: dict[str, str] = {}
    expected_runtime_urls: set[str] = set()
    for index, row_value in enumerate(artifacts):
        if not isinstance(row_value, dict):
            raise SystemExit(f"exact {label} release input row {index} is malformed")
        row = cast(dict[str, object], row_value)
        url = row.get("url")
        if not isinstance(url, str):
            raise SystemExit(f"exact {label} release input row {index} has no URL")
        relative = safe_relative(row.get("path"))
        source = release_inputs / relative
        target = root / "runtime" / relative
        copy_artifact_tree(source, target)
        local_url = f"{base_url}/transitions/{label}/runtime/{relative.as_posix()}"
        replacements[url] = local_url
        expected_runtime_urls.add(url)

    staged_package: Path | None = None
    package_absolute_url: str | None = None
    if package_path is not None:
        artifact = artifact_identity_from_manifest_package(manifest_bytes, package_path)
        package_record = assert_manifest_artifact(authority, artifact)
        package_url = package_record.get("url")
        if not isinstance(package_url, str):
            raise SystemExit(f"exact {label} package record has no URL")
        package_absolute_url = urljoin(manifest_url, package_url)
        staged_package = root / "package" / package_path.name
        copy_artifact_tree(package_path, staged_package)
        replacements[package_absolute_url] = (
            f"{base_url}/transitions/{label}/package/{package_path.name}"
        )

    transport = copy.deepcopy(authority)
    reverse: dict[str, str] = {}
    used: set[str] = set()
    _rewrite_transport_urls(
        transport,
        manifest_url=manifest_url,
        replacements=replacements,
        reverse=reverse,
        used=used,
    )
    if not expected_runtime_urls.issubset(used):
        missing = sorted(expected_runtime_urls - used)
        raise SystemExit(f"exact {label} transport omitted runtime URLs: {missing}")
    if package_absolute_url is not None and package_absolute_url not in used:
        raise SystemExit(f"exact {label} transport omitted its native package URL")

    restored = copy.deepcopy(transport)
    _restore_transport_urls(restored, reverse)
    if restored != authority:
        raise SystemExit(f"exact {label} transport changed release data beyond URL projection")
    transport_manifest = root / "manifest.json"
    transport_manifest.parent.mkdir(parents=True, exist_ok=True)
    transport_manifest.write_text(
        json.dumps(transport, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    return transport_manifest, staged_package


def stage_exact_release_transport(
    pairing: ExactReleasePairing,
    *,
    dist: Path,
    base_url: str,
) -> ExactReleaseTransport:
    """Build URL-only local projections around exact manifests and artifact bytes."""
    before_manifest, before_package = _stage_exact_transport_release(
        label="before",
        manifest_path=pairing.before_manifest,
        package_path=pairing.before_package,
        release_inputs=pairing.before_release_inputs,
        dist=dist,
        base_url=base_url,
    )
    after_manifest, after_package = _stage_exact_transport_release(
        label="after",
        manifest_path=pairing.after_manifest,
        package_path=pairing.after_package,
        release_inputs=pairing.after_release_inputs,
        dist=dist,
        base_url=base_url,
    )
    if after_package is None:
        raise SystemExit("exact candidate-after transport must stage its native package")
    current_route = f"/transitions/assets/{pairing.channel}/manifest.json"
    current_manifest = dist / Path(current_route.lstrip("/"))
    cross_channel = pairing.baseline_channel != pairing.channel
    initial_manifest = after_manifest if cross_channel else before_manifest
    copy_artifact_tree(initial_manifest, current_manifest)
    before_route = (
        f"/transitions/assets/{pairing.baseline_channel}/manifest.json"
        if cross_channel
        else current_route
    )
    before_current = dist / Path(before_route.lstrip("/"))
    if cross_channel:
        copy_artifact_tree(before_manifest, before_current)
    channel_catalog = dist / "transitions" / "channels.json"
    channel_catalog.write_text(
        json.dumps(
            exact_channel_catalog(
                baseline_channel=pairing.baseline_channel,
                target_channel=pairing.channel,
                before_route=before_route,
                before_manifest=before_current,
                before_blake3=file_blake3(before_current),
                target_route=current_route,
                target_manifest=current_manifest,
                target_blake3=file_blake3(current_manifest),
            ),
            indent=2,
            sort_keys=True,
        )
        + "\n",
        encoding="utf-8",
    )
    return ExactReleaseTransport(
        before_manifest=before_manifest,
        after_manifest=after_manifest,
        current_manifest=current_manifest,
        channel_catalog=channel_catalog,
        current_manifest_url=f"{base_url}{current_route}",
        before_manifest_url=f"{base_url}{before_route}",
        current_manifest_route=current_route,
        channel_catalog_url=f"{base_url}/transitions/channels.json",
        before_package=before_package,
        after_package=after_package,
    )


def promote_exact_manifest(manifest: Path, current_manifest: Path) -> None:
    """Atomically expose one already-staged manifest at the installed polling URL."""

    pending = current_manifest.with_suffix(".next")
    try:
        shutil.copyfile(manifest, pending)
        os.replace(pending, current_manifest)
    finally:
        pending.unlink(missing_ok=True)


def promote_exact_transport_manifest(
    transport: ExactReleaseTransport,
    manifest: Path,
) -> None:
    """Atomically expose and catalog-select one exact manifest's current bytes."""

    promote_exact_manifest(manifest, transport.current_manifest)
    catalog = json.loads(transport.channel_catalog.read_text(encoding="utf-8"))
    channels = catalog.get("channels")
    if not isinstance(channels, dict):
        raise SystemExit("exact transition channel catalog is malformed")
    selected = [
        manifest
        for channel in channels.values()
        if isinstance(channel, dict)
        for manifest in channel.get("manifests", [])
        if isinstance(manifest, dict)
        and manifest.get("url") == transport.current_manifest_route
        and manifest.get("status") == "current"
    ]
    if len(selected) != 1:
        raise SystemExit("exact transition channel catalog must select one current manifest")
    contents = manifest.read_bytes()
    selected[0]["version"] = json.loads(contents).get("version", selected[0].get("version"))
    selected[0]["digest"] = {
        "sha256": hashlib.sha256(contents).hexdigest(),
        "blake3": file_blake3(manifest),
    }
    pending = transport.channel_catalog.with_suffix(".next")
    try:
        pending.write_text(
            json.dumps(catalog, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        os.replace(pending, transport.channel_catalog)
    finally:
        pending.unlink(missing_ok=True)


def promote_exact_candidate_transport(transport: ExactReleaseTransport) -> None:
    """Atomically expose candidate-after bytes at the installed polling URL."""

    promote_exact_transport_manifest(transport, transport.after_manifest)


def _adversarial_runtime(manifest: dict[str, object]) -> dict[str, object]:
    runtime = manifest.get("runtime")
    if not isinstance(runtime, dict):
        raise SystemExit("exact adversarial candidate has no runtime")
    return cast(dict[str, object], runtime)


def _tamper_runtime_digest(manifest: dict[str, object], architecture: str) -> None:
    try:
        tamper_runtime_artifact_digest(manifest, architecture=architecture)
    except RuntimeError as error:
        raise SystemExit(f"cannot stage exact adversarial runtime: {error}") from error


def stage_adversarial_exact_candidates(
    pairing: ExactReleasePairing,
    transport: ExactReleaseTransport,
    *,
    output_dir: Path,
    architecture: str,
) -> AdversarialExactCandidates:
    """Derive local rejection candidates without changing authoritative release inputs."""

    authority_before = pairing.after_manifest.read_bytes()
    projected_before = transport.after_manifest.read_bytes()
    try:
        projected = json.loads(projected_before)
    except json.JSONDecodeError as error:
        raise SystemExit(f"exact projected candidate manifest is invalid: {error}") from error
    if not isinstance(projected, dict):
        raise SystemExit("exact projected candidate manifest must be an object")

    tampered = copy.deepcopy(projected)
    _tamper_runtime_digest(tampered, architecture)
    incompatible = copy.deepcopy(projected)
    _adversarial_runtime(incompatible)["min_capsem_version"] = "9999.0.0"

    output_dir.mkdir(parents=True, exist_ok=True)
    tampered_manifest = output_dir / "tampered-artifact-manifest.json"
    incompatible_manifest = output_dir / "incompatible-runtime-manifest.json"
    tampered_manifest.write_text(
        json.dumps(tampered, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    incompatible_manifest.write_text(
        json.dumps(incompatible, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    if pairing.after_manifest.read_bytes() != authority_before:
        raise SystemExit("adversarial staging mutated the authoritative candidate manifest")
    if transport.after_manifest.read_bytes() != projected_before:
        raise SystemExit("adversarial staging mutated the exact projected candidate manifest")
    if tampered_manifest.read_bytes() == projected_before:
        raise SystemExit("tampered artifact candidate did not change the projected manifest")
    if incompatible_manifest.read_bytes() == projected_before:
        raise SystemExit("incompatible runtime candidate did not change the projected manifest")
    return AdversarialExactCandidates(
        tampered_manifest=tampered_manifest,
        incompatible_manifest=incompatible_manifest,
    )


PREVIEW_ARTIFACT_BASE = "http://127.0.0.1:48761"


def replay_exact_release_preview(args: argparse.Namespace, pairing: ExactReleasePairing) -> int:
    """Run the native proof with exact snapshots served by the staging publisher."""
    try:
        publisher = immutable_preview_base(args.preview_url)
    except ValueError as error:
        raise SystemExit(str(error)) from error
    if not Path("/.dockerenv").is_file() or os.environ.get("CAPSEM_DEB_INSTALLED") != "1":
        raise SystemExit("preview replay requires the disposable Debian install container")
    if urllib.request.getproxies().get("https") != PREVIEW_PROXY:
        raise SystemExit("preview replay requires the local staging relay")
    validate_checked_in_marketing_install_surface(PROJECT_ROOT)
    origin = publisher.geturl()
    args.evidence_dir.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".preview-replay-", dir=args.evidence_dir) as scratch:
        work = Path(scratch)
        transport = _materialize_exact_release_preview(
            pairing, work=work, architecture=deb_arch(args.input_deb), route=publisher.path
        )
        verify_exact_release_preview(work / "publisher", origin)
        transport = replace(
            transport,
            preview=origin,
            before_manifest_url=f"{origin}/baseline/assets/{pairing.baseline_channel}/manifest.json",
            current_manifest_url=f"{origin}/candidate/assets/{pairing.channel}/manifest.json",
            channel_catalog_url=f"{origin}/candidate/channels.json",
        )
        dist = work / "artifacts"
        shutil.copy2(args.install_script, dist / "install.sh")
        manager = ["systemctl", "--user"]
        proxy = {
            "HTTPS_PROXY": PREVIEW_PROXY,
            "https_proxy": PREVIEW_PROXY,
            "NO_PROXY": "127.0.0.1,localhost",
            "no_proxy": "127.0.0.1,localhost",
            "HTTP_PROXY": "",
            "http_proxy": "",
            "ALL_PROXY": "",
            "all_proxy": "",
        }
        with serve_release_root(dist, port=urlparse(PREVIEW_ARTIFACT_BASE).port or 0) as base_url:
            run([*manager, "set-environment", *(f"{key}={value}" for key, value in proxy.items())])
            try:
                evidence = run_exact_installed_glowup(
                    pairing=pairing,
                    transport=transport,
                    install_script_url=f"{base_url}/install.sh",
                    release_base_url=base_url,
                    evidence_dir=args.evidence_dir / "exact-transition-evidence",
                    source_commit=args.source_commit,
                )
            finally:
                run([*manager, "unset-environment", *proxy])
            report = exact_glowup_report(pairing, transport, evidence, base_url)
    (args.evidence_dir / "report.json").write_text(
        json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    return 0


def _preview_polling_source(source: str) -> str:
    """Point the disposable installation's ordinary poller at one immutable snapshot."""
    return f"""systemctl --user stop capsem.service
{shlex.quote(sys.executable)} - "$HOME/.capsem/assets/manifest-metadata.json" {shlex.quote(source)} <<'PY'
import json
import os
import sys
import tempfile
from pathlib import Path

path = Path(sys.argv[1])
metadata = json.loads(path.read_bytes())
metadata['manifest_url'] = sys.argv[2]
with tempfile.NamedTemporaryFile(mode='w', dir=path.parent, delete=False) as file:
    try:
        json.dump(metadata, file)
        file.flush()
        os.replace(file.name, path)
    finally:
        Path(file.name).unlink(missing_ok=True)
PY"""


def stage_exact_release_preview(
    pairing: ExactReleasePairing, *, output: Path, architecture: str, preview_url: str
) -> None:
    """Produce immutable publisher metadata and the separate digest-bound local bytes."""
    route = _preview_base(preview_url).path
    if output.exists() or output.is_symlink():
        raise SystemExit(f"release preview output already exists: {output}")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".release-preview-", dir=output.parent) as temp:
        work = Path(temp) / "replay"
        _materialize_exact_release_preview(pairing, work=work, architecture=architecture, route=route)
        work.rename(output)


def _materialize_exact_release_preview(
    pairing: ExactReleasePairing, *, work: Path, architecture: str, route: str
) -> ExactReleaseTransport:
    transport = stage_exact_release_transport(
        pairing, dist=work / "artifacts", base_url=PREVIEW_ARTIFACT_BASE
    )
    rejections = stage_adversarial_exact_candidates(
        pairing, transport, output_dir=work / "rejections", architecture=architecture
    )
    snapshots = {
        "candidate": transport.after_manifest,
        "integrity-rejection": rejections.tampered_manifest,
        "compatibility-rejection": rejections.incompatible_manifest,
    }
    has_baseline = pairing.before is not None and not activates_first_runtime(
        transition=pairing.transition,
        before_manifest_bytes=pairing.before_manifest.read_bytes(),
    )
    if has_baseline:
        _write_preview_snapshot(
            work / "publisher" / "baseline",
            f"{route}/baseline",
            {pairing.baseline_channel: transport.before_manifest},
        )
    for name, manifest in snapshots.items():
        channels = {pairing.channel: manifest}
        if has_baseline and pairing.baseline_channel != pairing.channel:
            channels[pairing.baseline_channel] = transport.before_manifest
        _write_preview_snapshot(work / "publisher" / name, f"{route}/{name}", channels)
    mismatch = work / "publisher" / "manifest-digest-rejection"
    _write_preview_snapshot(
        mismatch, f"{route}/{mismatch.name}", {pairing.channel: transport.after_manifest}
    )
    # Serve different, valid JSON at the catalog's URL while retaining the
    # catalog's binding to the exact candidate. This isolates manifest digest
    # rejection from the artifact and compatibility checks that follow it.
    served_manifest = mismatch / "assets" / pairing.channel / "manifest.json"
    served_manifest.unlink()
    copy_artifact_tree(rejections.incompatible_manifest, served_manifest)
    return transport


def _write_preview_snapshot(root: Path, route: str, manifests: dict[str, Path]) -> None:
    records = {}
    for channel, manifest in manifests.items():
        relative = Path("assets", channel, "manifest.json").as_posix()
        copy_artifact_tree(manifest, root / relative)
        records[channel] = (f"{route}/{relative}", root / relative, file_blake3(manifest))
    (root / "channels.json").write_text(
        json.dumps(channel_catalog(records), indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )


class _PreviewRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise urllib.error.URLError("release fixture preview must serve its exact URLs directly")


def _preview_base(base_url: str) -> ParseResult:
    try:
        return preview_base(base_url)
    except ValueError as error:
        raise SystemExit(str(error)) from error


def verify_exact_release_preview(publisher: Path, base_url: str) -> None:
    """Require every externally served catalog and manifest to match the exact fixture."""
    parsed = _preview_base(base_url)
    inputs = sorted(publisher.rglob("*.json"))
    if not inputs:
        raise SystemExit(f"release fixture preview contains no publisher metadata: {publisher}")
    opener = urllib.request.build_opener(_PreviewRedirect())
    for path in inputs:
        route = path.relative_to(publisher).as_posix()
        expected = path.read_bytes()
        request = urllib.request.Request(
            f"{parsed.geturl()}/{route}", headers={"User-Agent": "capsem"}
        )
        try:
            served = _fetch_preview_document(opener, request, len(expected) + 1)
        except OSError as error:
            raise SystemExit(f"cannot verify release fixture preview {route}: {error}") from error
        if served != expected:
            raise SystemExit(f"release fixture preview differs from exact {route}")


def _fetch_preview_document(
    opener: urllib.request.OpenerDirector, request: urllib.request.Request, limit: int
) -> bytes:
    for attempt in range(3):
        try:
            with opener.open(request, timeout=15) as response:
                return response.read(limit)
        except urllib.error.HTTPError as error:
            error.close()
            if attempt == 2 or not (error.code in {408, 429} or 500 <= error.code < 600):
                raise
            time.sleep(1 << attempt)
    raise AssertionError("unreachable preview request retry")


def run(command: list[str], *, cwd: Path = PROJECT_ROOT, env: dict[str, str] | None = None) -> None:
    merged = os.environ.copy()
    if env:
        merged.update(env)
    print("+ " + " ".join(command), flush=True)
    subprocess.run(command, cwd=cwd, env=merged, check=True)


def deb_version(path: Path) -> str:
    return deb_field(path, "Version")


def deb_arch(path: Path) -> str:
    arch = deb_field(path, "Architecture")
    if arch not in {"amd64", "arm64"}:
        raise SystemExit(f"unsupported local glow-up deb architecture: {arch}")
    return arch


def file_sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def file_blake3(path: Path) -> str:
    try:
        from ... import crypto as blake3
    except ModuleNotFoundError:
        return subprocess.check_output(["b3sum", str(path)], text=True).split()[0]
    return blake3.blake3(path.read_bytes()).hexdigest()


def current_package_versions(manifest_path: Path) -> list[str]:
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    return sorted(
        package["version"]
        for package in manifest.get("packages", [])
        if isinstance(package, dict) and package.get("status") == "current"
    )


def report_disk_capacity(path: Path, label: str) -> None:
    usage = shutil.disk_usage(path)
    gib = 1024**3
    print(
        f"Disk capacity ({label}): {usage.free / gib:.1f} GiB free of {usage.total / gib:.1f} GiB",
        flush=True,
    )


def repack_deb(
    input_deb: Path,
    output_deb: Path,
    bin_dir: Path,
    assets_dir: Path,
    manifest_url: str,
) -> None:
    output_deb.parent.mkdir(parents=True, exist_ok=True)
    run(
        [
            "bash",
            "build_system/packaging/linux/repack-deb.sh",
            "--manifest",
            manifest_url,
            str(input_deb),
            str(bin_dir),
            str(assets_dir),
            str(output_deb),
        ]
    )


def stage_package_ready_artifact(input_deb: Path, output_deb: Path) -> None:
    output_deb.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(input_deb, output_deb)


def generate_sbom(output: Path, deb: Path) -> None:
    output.parent.mkdir(parents=True, exist_ok=True)
    run(
        [
            sys.executable,
            "build_system/scripts/release/generate-host-binary-sbom.py",
            "--output",
            str(output),
            str(deb),
        ]
    )


def copy_artifact_tree(source: Path, target: Path) -> None:
    """Stage an immutable artifact without duplicating it when possible.

    The local release server only reads these files.  A same-filesystem
    hardlink therefore preserves the exact bytes while avoiding another copy
    of the multi-gigabyte VM asset cohort late in ``just test``.  macOS and
    Linux both support this path.  Filesystems that cannot hardlink across the
    source/dist boundary retain the portable copy behavior.
    """
    target.parent.mkdir(parents=True, exist_ok=True)
    try:
        os.link(source, target)
    except OSError as error:
        fallback_errors = {
            errno.EACCES,
            errno.EPERM,
            errno.EXDEV,
            errno.ENOTSUP,
            errno.EOPNOTSUPP,
        }
        if error.errno not in fallback_errors:
            raise
        shutil.copy2(source, target)


def stage_manifest_artifacts(
    manifest_path: Path,
    assets_dir: Path,
    dist: Path,
    base_url: str,
) -> None:
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if isinstance(manifest.get("runtime"), dict):
        _stage_graph_manifest_artifacts(manifest_path, manifest, dist, base_url)
        return

    assets = manifest.get("assets")
    if not isinstance(assets, dict):
        raise SystemExit("local glow-up asset manifest has no assets object")
    version = assets.get("current")
    releases = assets.get("releases")
    release = releases.get(version) if isinstance(releases, dict) else None
    arches = release.get("arches") if isinstance(release, dict) else None
    if not isinstance(version, str) or not isinstance(arches, dict):
        raise SystemExit("local glow-up asset manifest has no current release arches")
    release_dir = dist / "assets" / "releases" / version
    release_dir.mkdir(parents=True, exist_ok=True)
    for arch, rows in arches.items():
        if not isinstance(arch, str) or not isinstance(rows, dict):
            raise SystemExit("local glow-up asset manifest has invalid architecture rows")
        for logical_name, descriptor in rows.items():
            source = assets_dir / arch / logical_name
            if not source.is_file() or not isinstance(descriptor, dict):
                raise SystemExit(f"local glow-up VM asset is missing: {source}")
            expected_size = descriptor.get("size")
            if source.stat().st_size != expected_size:
                raise SystemExit(f"local glow-up VM asset size mismatch: {source}")
            # The immediately following capsem-admin channel build validates
            # every source digest against this same manifest.
            copy_artifact_tree(source, release_dir / f"{arch}-{logical_name}")


def clone_manifest_for_channel(source: Path, destination: Path, channel: str) -> None:
    manifest = json.loads(source.read_text(encoding="utf-8"))
    if not isinstance(manifest, dict):
        raise SystemExit("local glow-up manifest must be an object")
    if isinstance(manifest.get("runtime"), dict):
        manifest["channel"] = channel
        destination.write_text(
            json.dumps(manifest, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        return
    shutil.copy2(source, destination)


def _stage_graph_manifest_artifacts(
    manifest_path: Path,
    manifest: dict[str, object],
    dist: Path,
    base_url: str,
) -> None:
    runtime = cast(dict[str, object], manifest["runtime"])
    if runtime.get("status") == "revoked":
        raise SystemExit("local glow-up release graph runtime is revoked")
    architectures = runtime.get("architectures")
    if not isinstance(architectures, list) or not architectures:
        raise SystemExit("local glow-up release runtime has no architectures")

    staged: list[tuple[dict[str, object], Path, Path, bytes]] = []
    staged_architectures: list[dict[str, object]] = []
    for architecture in architectures:
        if not isinstance(architecture, dict):
            raise SystemExit("local glow-up release runtime has malformed architecture")
        arch = cast(dict[str, object], architecture).get("architecture", "unknown")
        active_rows: list[tuple[str, int, dict[str, object], str]] = []
        for section in ("images", "evidence"):
            rows = cast(dict[str, object], architecture).get(section, [])
            if not isinstance(rows, list):
                raise SystemExit(f"local glow-up release runtime {arch} has malformed {section}")
            for index, row in enumerate(rows):
                if (
                    not isinstance(row, dict)
                    or cast(dict[str, object], row).get("status") == "revoked"
                ):
                    continue
                url = cast(dict[str, object], row).get("url")
                if not isinstance(url, str):
                    raise SystemExit(
                        f"local glow-up release runtime {arch} {section}[{index}] has no URL"
                    )
                active_rows.append((section, index, cast(dict[str, object], row), url))
        if not active_rows:
            raise SystemExit(f"local glow-up release runtime {arch} has no active artifacts")
        local_rows = [
            row
            for row in active_rows
            if (parsed := urlparse(row[3])).scheme == "file" and not parsed.netloc
        ]
        if local_rows and len(local_rows) != len(active_rows):
            raise SystemExit(
                f"local glow-up release runtime {arch} mixes staged and unstaged artifacts"
            )
        if not local_rows:
            continue
        staged_architectures.append(cast(dict[str, object], architecture))
        for section, index, row, url in active_rows:
            source = Path(unquote(urlparse(url).path))
            if not source.is_file():
                raise SystemExit(f"local glow-up graph artifact is missing: {source}")
            payload = source.read_bytes()
            label = (
                f"runtime {arch} {section}[{index}] "
                f"{row.get('name') or row.get('path') or row.get('kind') or url}"
            )
            try:
                verify_payload(payload, row, label)
            except ValueError as error:
                raise SystemExit(str(error)) from error
            digest = cast(dict[str, object], row["digest"])
            sha256 = cast(str, digest["sha256"]).lower()
            filename = source.name
            if not filename or filename in {".", ".."}:
                raise SystemExit(f"local glow-up graph artifact has unsafe name: {url}")
            relative = Path("artifacts") / "sha256" / sha256 / filename
            staged.append((row, source, dist / relative, payload))
    if not staged_architectures:
        raise SystemExit("local glow-up release runtime has no fully staged architectures")
    runtime["architectures"] = staged_architectures

    for row, source, target, payload in staged:
        if target.exists():
            if not target.is_file() or target.read_bytes() != payload:
                raise SystemExit(f"local glow-up graph artifact collision: {target}")
        else:
            copy_artifact_tree(source, target)
        relative = target.relative_to(dist).as_posix()
        row["url"] = f"{base_url.rstrip('/')}/{relative}"

    manifest_path.write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )


def check_generated_release(
    base_url: str,
    manifest_url: str,
    expected_deb: Path,
    dist: Path,
    channel: str,
    *,
    expected_version: str | None = None,
    expected_architecture: str | None = None,
) -> ArtifactIdentity:
    request = urllib.request.Request(
        manifest_url,
        headers={"User-Agent": "capsem-release-client/1"},
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        manifest = json.loads(response.read())
    packages = manifest.get("packages")
    if not isinstance(packages, list) or not packages:
        raise SystemExit(f"generated {channel} release manifest has no packages")
    package = next((item for item in packages if item.get("name") == expected_deb.name), None)
    if package is None:
        raise SystemExit(f"generated {channel} release manifest missing {expected_deb.name}")
    package_url = str(package.get("url", ""))
    if not package_url.startswith(f"{base_url}/releases/download/"):
        raise SystemExit(f"generated {channel} package URL is not local: {package.get('url')}")
    package_path = dist / package_url.removeprefix(f"{base_url}/")
    if not package_path.is_file():
        raise SystemExit(f"generated {channel} package URL is not served: {package_url}")
    inferred = re.fullmatch(r"Capsem_(.+)_(amd64|arm64)\.deb", expected_deb.name)
    if inferred is None:
        raise SystemExit(f"cannot infer release identity from {expected_deb.name}")
    artifact = ArtifactIdentity.from_path(
        expected_deb if expected_deb.is_file() else package_path,
        version=expected_version or inferred.group(1),
        platform="linux",
        architecture=expected_architecture or inferred.group(2),
    )
    if expected_version is not None and expected_architecture is not None:
        package = assert_manifest_artifact(manifest, artifact)
    runtime_artifacts = release_runtime_artifacts(manifest)
    missing_assets: list[str] = []
    staged_assets: list[tuple[str, Path, dict[str, object]]] = []
    for record in runtime_artifacts:
        url = cast(str, record["url"])
        artifact_path = local_release_artifact_path(base_url, url, dist)
        if not artifact_path.is_file():
            missing_assets.append(url)
        else:
            staged_assets.append((url, artifact_path, record))
    if missing_assets:
        raise SystemExit(
            f"generated {channel} release is missing VM asset blob(s): " + ", ".join(missing_assets)
        )
    for url, artifact_path, record in staged_assets:
        try:
            verify_payload(
                artifact_path.read_bytes(),
                record,
                f"generated {channel} runtime artifact {url}",
            )
        except ValueError as error:
            raise SystemExit(str(error)) from error
    return artifact


def local_release_artifact_path(base_url: str, url: str, dist: Path) -> Path:
    base = urlparse(base_url)
    parsed = urlparse(url)
    if parsed.query or parsed.fragment:
        raise SystemExit(f"generated VM asset URL has query or fragment: {url}")
    if parsed.scheme or parsed.netloc:
        if (parsed.scheme, parsed.netloc) != (base.scheme, base.netloc):
            raise SystemExit(f"generated VM asset URL is not local: {url}")
    elif not url.startswith("/") or url.startswith("//"):
        raise SystemExit(f"generated VM asset URL is not manifest-root-relative: {url}")
    try:
        relative = safe_relative(
            unquote(parsed.path).lstrip("/"),
            "generated VM asset URL",
        )
    except ValueError as error:
        raise SystemExit(str(error)) from error
    return dist / relative


def release_asset_urls(manifest: dict[str, object]) -> list[str]:
    return [cast(str, record["url"]) for record in release_runtime_artifacts(manifest)]


def release_runtime_artifacts(manifest: dict[str, object]) -> list[dict[str, object]]:
    runtime = manifest.get("runtime")
    if not isinstance(runtime, dict):
        raise SystemExit("generated release manifest has no runtime")
    architectures = cast(dict[str, object], runtime).get("architectures")
    artifacts: list[dict[str, object]] = []
    image_count = 0
    for architecture in architectures if isinstance(architectures, list) else ():
        if not isinstance(architecture, dict):
            continue
        architecture_fields = cast(dict[str, object], architecture)
        for section in ("images", "evidence"):
            rows = architecture_fields.get(section)
            for row in rows if isinstance(rows, list) else ():
                if isinstance(row, dict) and isinstance(row.get("url"), str):
                    artifacts.append(cast(dict[str, object], row))
                    image_count += 1 if section == "images" else 0
    if image_count == 0:
        raise SystemExit("generated release manifest has no VM asset URLs")
    return artifacts


def record_update_audit_marker(path: Path) -> None:
    """Capture the last installed audit line before exposing new candidate bytes."""

    audit = Path.home() / ".capsem" / "logs" / "update.log"
    lines = len(audit.read_text(encoding="utf-8").splitlines()) if audit.is_file() else 0
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"{lines}\n", encoding="utf-8")


def run_exact_installed_glowup(
    *,
    pairing: ExactReleasePairing,
    transport: ExactReleaseTransport,
    install_script_url: str,
    release_base_url: str,
    evidence_dir: Path,
    source_commit: SourceCommit,
) -> ExactInstalledGlowupEvidence:
    try:
        return _run_exact_installed_glowup(
            pairing=pairing,
            transport=transport,
            install_script_url=install_script_url,
            release_base_url=release_base_url,
            evidence_dir=evidence_dir,
            source_commit=source_commit,
        )
    finally:
        installed_probe.clear_accelerated_automatic_update_polling(run)


def _run_exact_installed_glowup(
    *,
    pairing: ExactReleasePairing,
    transport: ExactReleaseTransport,
    install_script_url: str,
    release_base_url: str,
    evidence_dir: Path,
    source_commit: SourceCommit,
) -> ExactInstalledGlowupEvidence:
    before_artifact = (
        None
        if pairing.before_package is None
        else artifact_identity_from_manifest_package(
            pairing.before_manifest.read_bytes(),
            pairing.before_package,
        )
    )
    after_artifact = artifact_identity_from_manifest_package(
        pairing.after_manifest.read_bytes(),
        pairing.after_package,
    )
    for artifact in (before_artifact, after_artifact):
        if artifact is not None and artifact.platform != "linux":
            raise SystemExit("Linux installed glow-up requires exact Linux package artifacts")
    if before_artifact is not None and before_artifact.architecture != after_artifact.architecture:
        raise SystemExit("exact installed transition cannot change package architecture")

    evidence_dir.mkdir(parents=True, exist_ok=True)
    probe_functions = installed_probe.exact_installed_probe_shell(evidence_dir)
    automatic_state = evidence_dir / "candidate-automatic-state.json"
    disable_automatic = (
        installed_apply.shell(PROJECT_ROOT, "disable-automatic", automatic_state)
        + "\nsystemctl --user restart capsem.service\nwait_for_service"
    )

    def install_script(label: str, *, candidate: bool) -> str:
        """Install one side of the pairing from nothing and probe it."""
        artifact, package = (
            (after_artifact, pairing.after_package)
            if candidate
            else (before_artifact, pairing.before_package)
        )
        if artifact is None or package is None:
            raise SystemExit("an upgrade transition cannot boot an absent public-before package")
        manifest = transport.after_manifest if candidate else transport.before_manifest
        channel = pairing.channel if candidate else pairing.baseline_channel
        manifest_url = (
            transport.current_manifest_url if candidate else transport.before_manifest_url
        )
        catalog_url = (
            f"{transport.preview}/baseline/channels.json"
            if transport.preview is not None and not candidate
            else transport.channel_catalog_url
        )
        return f"""
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive
{probe_functions}
sudo apt-get remove --purge -y capsem || true
rm -rf "$HOME/.capsem"
# The predecessor writes its service PID using systemd's file creation mask.
# Use a private process environment for the disposable installed proof.
install -d -m 0700 "$HOME/.config/systemd/user/capsem.service.d"
printf '[Service]\\nUMask=0077\\n' > "$HOME/.config/systemd/user/capsem.service.d/release-qualification.conf"
systemctl --user daemon-reload
curl -fsSL {shlex.quote(install_script_url)} | \
  CAPSEM_CHANNEL={shlex.quote(channel)} \
  CAPSEM_RELEASE_BASE_URL={shlex.quote(release_base_url)} \
  CAPSEM_MANIFEST_URL={shlex.quote(manifest_url)} sh
CAPSEM_HOME="$HOME/.capsem" CAPSEM_RUN_DIR="$HOME/.capsem/run" \
  CAPSEM_RELEASE_CHANNELS_URL={shlex.quote(catalog_url)} \
  "$HOME/.capsem/bin/capsem" update --assets --channel {shlex.quote(channel)}
observe_update_transition fresh_install activated \
  {shlex.quote(manifest_url)} \
  {shlex.quote(file_sha256(manifest))} 0 \
  {shlex.quote(str(evidence_dir / f"{label}-transition.json"))}
systemctl --user set-environment \
  CAPSEM_AUTOMATIC_UPDATE_INITIAL_DELAY_SECS=2 \
  CAPSEM_AUTOMATIC_UPDATE_POLL_SECS=2
systemctl --user restart capsem.service
probe_installed_transition {label} \
  {shlex.quote(manifest_url)} \
  {shlex.quote(channel)} \
  {shlex.quote(artifact.version)} \
  {shlex.quote(str(package))} \
  {shlex.quote(artifact.platform)} \
  {shlex.quote(artifact.architecture.value)}
{"" if candidate else disable_automatic}
"""

    candidate_marker = evidence_dir / "candidate-after-audit-line"

    def expose_candidate() -> None:
        """Mark the audit, then let the installation see the candidate."""
        record_update_audit_marker(candidate_marker)
        if transport.preview is None:
            promote_exact_candidate_transport(transport)
        elif pairing.baseline_channel == pairing.channel:
            # A preview snapshot is immutable: the candidate is another URL, so
            # Apply only sees it once the installation polls that one.
            run(["bash", "-lc", _preview_polling_source(transport.current_manifest_url)])

    request_apply = installed_apply.request_shell(
        PROJECT_ROOT,
        evidence_dir,
        source=transport.current_manifest_url,
        digest=file_sha256(transport.after_manifest),
        source_commit=str(source_commit),
    )
    #: The candidate is installed from nothing: there is no predecessor, or
    #: there is one it is declared not to install over.
    first_activation = activates_first_runtime(
        transition=pairing.transition, before_manifest_bytes=pairing.before_manifest.read_bytes()
    )
    predecessor_refusal = None
    if first_activation:
        if transport.preview is None:
            promote_exact_candidate_transport(transport)
    elif before_artifact is not None and clean_break.refuses_upgrade_from(
        PROJECT_ROOT, before_artifact.version
    ):
        if pairing.baseline_channel != pairing.channel:
            raise SystemExit("a channel cannot switch from a release it does not install over")
        run(["bash", "-lc", install_script("predecessor", candidate=False)])
        expose_candidate()
        predecessor_refusal = clean_break.prove(
            run,
            probes=probe_functions,
            apply=request_apply,
            marker=candidate_marker,
            digest=file_sha256(transport.after_manifest),
            before=clean_break.Release(
                before_artifact.version,
                before_artifact.path,
                transport.before_manifest,
                transport.before_manifest_url,
            ),
            after=clean_break.Release(
                after_artifact.version,
                after_artifact.path,
                transport.after_manifest,
                transport.current_manifest_url,
            ),
        )
        first_activation = True
    fresh_transition = evidence_dir / "fresh-install-transition.json"
    run(["bash", "-lc", install_script("fresh-install", candidate=first_activation)])

    candidate_transition = evidence_dir / "candidate-after-transition.json"
    channel_roundtrip: tuple[dict[str, object], ...] = ()
    if not first_activation:
        expose_candidate()
        switch = explicit_channel_switch_args(pairing.transition, pairing.channel)
        switch_command = ""
        if switch:
            switch_command = (
                'CAPSEM_HOME="$HOME/.capsem" CAPSEM_RUN_DIR="$HOME/.capsem/run" '
                f"CAPSEM_RELEASE_CHANNELS_URL={shlex.quote(transport.channel_catalog_url)} "
                '"$HOME/.capsem/bin/capsem" '
                + " ".join(shlex.quote(argument) for argument in switch)
            )
        apply_command = "" if switch_command else request_apply
        if transport.preview is not None and apply_command:
            apply_command = (
                f"systemctl --user start capsem.service\nwait_for_service\n{apply_command}"
            )
        restore_automatic = installed_apply.shell(
            PROJECT_ROOT, "restore-automatic", automatic_state, "--state", str(automatic_state)
        )
        after_script = f"""
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive
{probe_functions}
{switch_command}
{apply_command}
observe_update_transition {shlex.quote(pairing.transition.value)} activated \
  {shlex.quote(transport.current_manifest_url)} \
  {shlex.quote(file_sha256(transport.after_manifest))} \
  "$(cat {shlex.quote(str(candidate_marker))})" \
  {shlex.quote(str(candidate_transition))}
probe_installed_transition candidate-after \
  {shlex.quote(transport.current_manifest_url)} \
  {shlex.quote(pairing.channel)} \
  {shlex.quote(after_artifact.version)} \
  {shlex.quote(str(pairing.after_package))} \
  {shlex.quote(after_artifact.platform)} \
  {shlex.quote(after_artifact.architecture.value)}
"""
        run(["bash", "-lc", after_script])
        if not switch_command:
            installed_apply.complete(
                evidence_dir,
                expected=pairing.after,
                kind=pairing.transition.value,
                source=transport.current_manifest_url,
                digest=file_sha256(transport.after_manifest),
                authoritative_digest=file_sha256(pairing.after_manifest),
                source_commit=str(source_commit),
            )
        if (
            transport.preview is not None
            and pairing.transition is TransitionKind.CHANNEL_SWITCH
            and pairing.before is not None
            and pairing.before.package_sha256 == pairing.after.package_sha256
        ):
            channel_roundtrip = _run_exact_channel_roundtrip(
                before=pairing.before,
                after=pairing.after,
                transport=transport,
                artifact=after_artifact,
                package=pairing.after_package,
                evidence_dir=evidence_dir,
            )
        run(["bash", "-lc", restore_automatic])

    adversarial = stage_adversarial_exact_candidates(
        pairing,
        transport,
        output_dir=evidence_dir / "adversarial",
        architecture=after_artifact.architecture.value,
    )
    tamper_evidence = evidence_dir / "tampered-rejection.json"
    tamper_marker = evidence_dir / "tampered-audit-line"
    record_update_audit_marker(tamper_marker)
    tamper_source = transport.rejection_source("integrity-rejection")
    if transport.preview is None:
        promote_exact_transport_manifest(transport, adversarial.tampered_manifest)
    else:
        run(["bash", "-lc", _preview_polling_source(tamper_source)])
    tamper_script = f"""
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive
{probe_functions}
cp "$CAPSEM_HOME_DIR/assets/manifest.json" \
  "$EVIDENCE_DIR/tampered-before-manifest.json"
runtime_digest_before=$(installed_runtime_digest)
previous_manifest_sha=$(sha256sum "$EVIDENCE_DIR/tampered-before-manifest.json" | cut -d' ' -f1)
assert_manifest_served {shlex.quote(tamper_source)} \
  {shlex.quote(file_sha256(adversarial.tampered_manifest))} "the tampered manifest"
systemctl --user restart capsem.service
observe_update_transition tampered_artifact rejected \
  {shlex.quote(tamper_source)} \
  {shlex.quote(file_sha256(adversarial.tampered_manifest))} \
  "$(cat {shlex.quote(str(tamper_marker))})" \
  {shlex.quote(str(tamper_evidence))} "$previous_manifest_sha"
cmp "$EVIDENCE_DIR/tampered-before-manifest.json" \
  "$CAPSEM_HOME_DIR/assets/manifest.json"
! cmp -s {shlex.quote(str(adversarial.tampered_manifest))} \
  "$CAPSEM_HOME_DIR/assets/manifest.json"
test "$(installed_runtime_digest)" = "$runtime_digest_before"
dpkg-query -W -f='${{Version}}' capsem \
  | grep -Fx {shlex.quote(after_artifact.version)}
"""
    try:
        run(["bash", "-lc", tamper_script])
    finally:
        if transport.preview is None:
            promote_exact_candidate_transport(transport)
        else:
            run(["bash", "-lc", _preview_polling_source(transport.current_manifest_url)])

    incompatible_evidence = evidence_dir / "incompatible-rejection.json"
    incompatible_marker = evidence_dir / "incompatible-audit-line"
    record_update_audit_marker(incompatible_marker)
    incompatible_source = transport.rejection_source("compatibility-rejection")
    if transport.preview is None:
        promote_exact_transport_manifest(transport, adversarial.incompatible_manifest)
    else:
        run(["bash", "-lc", _preview_polling_source(incompatible_source)])
    incompatible_script = f"""
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive
{probe_functions}
cp "$CAPSEM_HOME_DIR/assets/manifest.json" \
  "$EVIDENCE_DIR/incompatible-before-manifest.json"
runtime_digest_before=$(installed_runtime_digest)
previous_manifest_sha=$(sha256sum "$EVIDENCE_DIR/incompatible-before-manifest.json" | cut -d' ' -f1)
assert_manifest_served {shlex.quote(incompatible_source)} \
  {shlex.quote(file_sha256(adversarial.incompatible_manifest))} \
  "the incompatible-runtime manifest"
systemctl --user restart capsem.service
observe_update_transition incompatible_runtime rejected \
  {shlex.quote(incompatible_source)} \
  {shlex.quote(file_sha256(adversarial.incompatible_manifest))} \
  "$(cat {shlex.quote(str(incompatible_marker))})" \
  {shlex.quote(str(incompatible_evidence))} "$previous_manifest_sha"
cmp "$EVIDENCE_DIR/incompatible-before-manifest.json" \
  "$CAPSEM_HOME_DIR/assets/manifest.json"
! cmp -s {shlex.quote(str(adversarial.incompatible_manifest))} \
  "$CAPSEM_HOME_DIR/assets/manifest.json"
test "$(installed_runtime_digest)" = "$runtime_digest_before"
dpkg-query -W -f='${{Version}}' capsem \
  | grep -Fx {shlex.quote(after_artifact.version)}
"""
    try:
        run(["bash", "-lc", incompatible_script])
    finally:
        if transport.preview is None:
            promote_exact_candidate_transport(transport)
        else:
            run(["bash", "-lc", _preview_polling_source(transport.current_manifest_url)])

    preserved_script = f"""
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive
{probe_functions}
systemctl --user restart capsem.service
probe_installed_transition rejection-preserved \
  {shlex.quote(transport.current_manifest_url)} \
  {shlex.quote(pairing.channel)} \
  {shlex.quote(after_artifact.version)} \
  {shlex.quote(str(pairing.after_package))} \
  {shlex.quote(after_artifact.platform)} \
  {shlex.quote(after_artifact.architecture.value)}
"""
    run(["bash", "-lc", preserved_script])

    manifest_digest_rejection = None
    if transport.preview is not None:
        manifest_digest_rejection = installed_probe.prove_installed_manifest_digest_rejection(
            channel=pairing.channel,
            catalog_url=f"{transport.preview}/manifest-digest-rejection/channels.json",
            declared_digest=file_sha256(transport.after_manifest),
            served_digest=file_sha256(adversarial.incompatible_manifest),
        )

    corporate_channel_lock = None
    if channel_roundtrip:
        alternate_source = cast(str, channel_roundtrip[0]["manifest_url"])
        corporate_channel_lock = evidence_dir / "corporate-channel-lock.json"
        installed_probe.prove_corporate_channel_lock(
            source=transport.current_manifest_url,
            alternate_source=alternate_source,
            catalog_url=transport.channel_catalog_url,
            public_channel=pairing.baseline_channel,
            manifest=transport.after_manifest,
            evidence=corporate_channel_lock,
        )

    fresh_installed = evidence_dir / "fresh-install-installed.json"
    fresh_doctor = evidence_dir / "fresh-install-doctor.json"
    fresh_winterfell = evidence_dir / "fresh-install-winterfell.json"
    return ExactInstalledGlowupEvidence(
        fresh_transition=fresh_transition,
        fresh_installed=fresh_installed,
        fresh_doctor=fresh_doctor,
        fresh_winterfell=fresh_winterfell,
        candidate_installed=(
            fresh_installed if first_activation else evidence_dir / "candidate-after-installed.json"
        ),
        candidate_doctor=(
            fresh_doctor if first_activation else evidence_dir / "candidate-after-doctor.json"
        ),
        candidate_winterfell=(
            fresh_winterfell
            if first_activation
            else evidence_dir / "candidate-after-winterfell.json"
        ),
        candidate_transition=(fresh_transition if first_activation else candidate_transition),
        tamper_rejection=tamper_evidence,
        incompatible_rejection=incompatible_evidence,
        preserved_installed=evidence_dir / "rejection-preserved-installed.json",
        preserved_doctor=evidence_dir / "rejection-preserved-doctor.json",
        preserved_winterfell=evidence_dir / "rejection-preserved-winterfell.json",
        fresh_uses_after=first_activation,
        candidate_apply=(
            None if first_activation or switch_command else evidence_dir / "candidate-apply.json"
        ),
        channel_roundtrip=channel_roundtrip,
        corporate_channel_lock=corporate_channel_lock,
        manifest_digest_rejection=manifest_digest_rejection,
        predecessor_refusal=predecessor_refusal,
    )


def _run_exact_channel_roundtrip(
    *,
    before: PairingIdentity,
    after: PairingIdentity,
    transport: ExactReleaseTransport,
    artifact: ArtifactIdentity,
    package: Path,
    evidence_dir: Path,
) -> tuple[dict[str, object], ...]:
    """Verify both switches through the candidate catalog using one exact binary."""
    return_path = Path("assets", before.channel, "manifest.json").as_posix()
    returned_source = urljoin(transport.channel_catalog_url, return_path)
    switches = (
        ("return-channel", after, before, returned_source, transport.before_manifest),
        ("restore-candidate", before, after, transport.current_manifest_url, transport.after_manifest),
    )
    probes = installed_probe.exact_installed_probe_shell(evidence_dir)
    rows = []
    for label, previous, selected, source, manifest in switches:
        checked = installed_probe.prove_installed_channel_check(
            channel=selected.channel,
            source=source,
            catalog_url=transport.channel_catalog_url,
            loopback_catalog_url=f"{PREVIEW_ARTIFACT_BASE}/channels.json",
            manifest=manifest,
            package_version=selected.package_version,
        )
        marker = evidence_dir / f"{label}-audit-line"
        verdict = evidence_dir / f"{label}-transition.json"
        digest = file_sha256(manifest)
        record_update_audit_marker(marker)
        command = f"""
set -euxo pipefail
{probes}
CAPSEM_HOME="$HOME/.capsem" CAPSEM_RUN_DIR="$HOME/.capsem/run" \
  CAPSEM_RELEASE_CHANNELS_URL={shlex.quote(transport.channel_catalog_url)} \
  "$HOME/.capsem/bin/capsem" update --assets --channel {shlex.quote(selected.channel)}
observe_update_transition channel_switch activated \
  {shlex.quote(source)} {shlex.quote(digest)} \
  "$(cat {shlex.quote(str(marker))})" {shlex.quote(str(verdict))}
probe_installed_transition {label} \
  {shlex.quote(source)} {shlex.quote(selected.channel)} \
  {shlex.quote(artifact.version)} {shlex.quote(str(package))} \
  {shlex.quote(artifact.platform)} {shlex.quote(artifact.architecture.value)}
"""
        run(["bash", "-lc", command])
        _validate_transition_verdict_file(
            verdict,
            kind="channel_switch",
            result="activated",
            source=source,
            candidate_manifest_sha256=digest,
        )
        _validate_exact_installed_state(evidence_dir / f"{label}-installed.json", selected)
        row = build_transition_evidence(
            kind=TransitionKind.CHANNEL_SWITCH,
            before=previous,
            after=selected,
            result="activated",
            doctor_passed=_probe_report_passed(
                evidence_dir / f"{label}-doctor.json", "capsem.installed_doctor.v1"
            ),
            winterfell_passed=_probe_report_passed(
                evidence_dir / f"{label}-winterfell.json", "capsem.installed_winterfell.v1"
            ),
        )
        row.update(manifest_url=source, manifest_sha256=digest, update_check=checked)
        rows.append(row)
    return tuple(rows)


def _probe_report_passed(path: Path, expected_schema: str) -> bool:
    try:
        report = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise SystemExit(
            f"installed transition probe report is unreadable: {path}: {error}"
        ) from error
    if not isinstance(report, dict):
        raise SystemExit(f"installed transition probe report is not an object: {path}")
    if report.get("schema") != expected_schema or report.get("passed") is not True:
        raise SystemExit(f"installed transition probe failed: {path}: {report}")
    return True


def _validate_exact_installed_state(
    path: Path,
    pairing: PairingIdentity,
) -> None:
    try:
        installed = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise SystemExit(f"installed transition evidence is unreadable: {path}: {error}") from error
    if not isinstance(installed, dict):
        raise SystemExit(f"installed transition evidence is not an object: {path}")
    installed["package_receipt"] = True
    installed["binary_cohort"] = True
    validate_installed_evidence(installed)
    if installed.get("channel") != pairing.channel:
        raise SystemExit(f"installed transition evidence has wrong channel: {path}")
    if installed.get("package_version") != pairing.package_version:
        raise SystemExit(f"installed transition evidence has wrong package version: {path}")


def _load_transition_verdict(path: Path) -> dict[str, object]:
    try:
        verdict = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise SystemExit(f"transition verdict is unreadable: {path}: {error}") from error
    if not isinstance(verdict, dict):
        raise SystemExit(f"transition verdict is not an object: {path}")
    return cast(dict[str, object], verdict)


def _validate_transition_verdict_file(
    path: Path,
    *,
    kind: str,
    result: str,
    source: str,
    candidate_manifest_sha256: str,
    previous_manifest_sha256: str | None = None,
) -> None:
    try:
        validate_transition_verdict(
            _load_transition_verdict(path),
            kind=kind,
            result=result,
            source=source,
            candidate_manifest_sha256=candidate_manifest_sha256,
            previous_manifest_sha256=previous_manifest_sha256,
        )
    except RuntimeError as error:
        raise SystemExit(f"transition verdict failed: {path}: {error}") from error


def exact_installed_transition_rows(
    pairing: ExactReleasePairing,
    transport: ExactReleaseTransport,
    evidence: ExactInstalledGlowupEvidence,
) -> list[dict[str, object]]:
    fresh_pairing = pairing.after if evidence.fresh_uses_after else pairing.before
    if fresh_pairing is None:
        raise SystemExit("an upgrade transition must install its public-before pairing first")
    _validate_exact_installed_state(evidence.fresh_installed, fresh_pairing)
    if not evidence.fresh_uses_after:
        _validate_exact_installed_state(evidence.candidate_installed, pairing.after)
    _validate_exact_installed_state(evidence.preserved_installed, pairing.after)
    fresh_transport = (
        transport.after_manifest if evidence.fresh_uses_after else transport.before_manifest
    )
    _validate_transition_verdict_file(
        evidence.fresh_transition,
        kind="fresh_install",
        result="activated",
        source=(
            transport.current_manifest_url
            if evidence.fresh_uses_after
            else transport.before_manifest_url
        ),
        candidate_manifest_sha256=file_sha256(fresh_transport),
    )
    if not evidence.fresh_uses_after:
        _validate_transition_verdict_file(
            evidence.candidate_transition,
            kind=pairing.transition.value,
            result="activated",
            source=transport.current_manifest_url,
            candidate_manifest_sha256=file_sha256(transport.after_manifest),
        )
    installed_after_sha256 = file_sha256(transport.after_manifest)
    for path, kind, scenario in (
        (evidence.tamper_rejection, "tampered_artifact", "integrity-rejection"),
        (evidence.incompatible_rejection, "incompatible_runtime", "compatibility-rejection"),
    ):
        verdict = _load_transition_verdict(path)
        candidate_sha256 = verdict.get("candidate_manifest_sha256")
        if not isinstance(candidate_sha256, str) or candidate_sha256 == installed_after_sha256:
            raise SystemExit(f"{kind} verdict does not identify a distinct candidate: {path}")
        _validate_transition_verdict_file(
            path,
            kind=kind,
            result="rejected",
            source=transport.rejection_source(scenario),
            candidate_manifest_sha256=candidate_sha256,
            previous_manifest_sha256=installed_after_sha256,
        )
    fresh_doctor = _probe_report_passed(
        evidence.fresh_doctor,
        "capsem.installed_doctor.v1",
    )
    fresh_winterfell = _probe_report_passed(
        evidence.fresh_winterfell,
        "capsem.installed_winterfell.v1",
    )
    if evidence.fresh_uses_after:
        candidate_doctor = fresh_doctor
        candidate_winterfell = fresh_winterfell
    else:
        candidate_doctor = _probe_report_passed(
            evidence.candidate_doctor,
            "capsem.installed_doctor.v1",
        )
        candidate_winterfell = _probe_report_passed(
            evidence.candidate_winterfell,
            "capsem.installed_winterfell.v1",
        )
    preserved_doctor = _probe_report_passed(
        evidence.preserved_doctor,
        "capsem.installed_doctor.v1",
    )
    preserved_winterfell = _probe_report_passed(
        evidence.preserved_winterfell,
        "capsem.installed_winterfell.v1",
    )
    transitions = [
        build_transition_evidence(
            kind=TransitionKind.FRESH_INSTALL,
            before=None,
            after=fresh_pairing,
            result="activated",
            doctor_passed=fresh_doctor,
            winterfell_passed=fresh_winterfell,
        ),
    ]
    if not evidence.fresh_uses_after:
        transitions.append(
            build_transition_evidence(
                kind=pairing.transition,
                before=pairing.before,
                after=pairing.after,
                result="activated",
                doctor_passed=candidate_doctor,
                winterfell_passed=candidate_winterfell,
                staged_runtime_sha256=(
                    pairing.after.runtime_sha256
                    if pairing.transition is TransitionKind.RUNTIME_THEN_BINARY
                    else None
                ),
            )
        )
    transitions.append(
        build_transition_evidence(
            kind=TransitionKind.TAMPER_REJECTION,
            before=pairing.after,
            after=pairing.after,
            result="rejected",
            doctor_passed=preserved_doctor,
            winterfell_passed=preserved_winterfell,
            preserved_previous=True,
        )
    )
    return transitions


def run_installed_glowup(
    *,
    install_script_url: str,
    release_base_url: str,
    stable_manifest_url: str,
    nightly_manifest_url: str,
    corp_manifest_url: str,
    package_version: str,
    stable_package: Path,
    nightly_package: Path,
    package_architecture: str,
    packaged_identity: dict[str, str] | None = None,
    evidence_out: Path | None = None,
) -> None:
    # Exact selected bytes and package-owned future polling provenance are
    # separate authorities during hermetic native installation.
    fresh_manifest_url = (
        packaged_identity["manifest_url"] if packaged_identity else stable_manifest_url
    )
    fresh_stable_channel = packaged_identity["channel"] if packaged_identity else "stable"
    fresh_nightly_manifest_url = (
        packaged_identity["manifest_url"] if packaged_identity else nightly_manifest_url
    )
    fresh_nightly_channel = packaged_identity["channel"] if packaged_identity else "nightly"

    installed_evidence = (
        evidence_out or PROJECT_ROOT / "cache" / "target" / "local-release-glowup-evidence.json"
    )
    evidence_arg = shlex.quote(str(installed_evidence))
    transition_evidence_dir = installed_evidence.parent / "channel-transition-evidence"
    probe_functions = installed_probe.exact_installed_probe_shell(transition_evidence_dir)
    script = f"""
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive
{probe_functions}
check_update_log() {{
  event="$1"
  source="$2"
  {shlex.quote(sys.executable)} - "$event" "$source" "$HOME/.capsem/logs/update.log" <<'PY'
import json
import pathlib
import sys
event, source, path = sys.argv[1:]
rows = [json.loads(line) for line in pathlib.Path(path).read_text().splitlines()]
if not any(row.get("event") == event and row.get("source") == source for row in rows):
    raise SystemExit(f"missing correlated update audit event={{event}} source={{source}}")
PY
}}
check_origin_channel() {{
  channel="$1"
  source="$2"
  locked="$3"
  {shlex.quote(sys.executable)} - "$channel" "$source" "$locked" \
    "$HOME/.capsem/assets/manifest-metadata.json" <<'PY'
import json
import pathlib
import sys
channel, source, locked, path = sys.argv[1:]
origin = json.loads(pathlib.Path(path).read_text())
assert origin["channel"] == channel, origin
assert origin["manifest_url"] == source, origin
assert origin["channel_locked"] is (locked == "true"), origin
PY
}}
release_channels_url={release_base_url}/channels.json
sudo apt-get remove --purge -y capsem || true
rm -rf "$HOME/.capsem"
curl -fsSL {install_script_url} | CAPSEM_CHANNEL=stable CAPSEM_RELEASE_BASE_URL={release_base_url} sh
test -x "$HOME/.capsem/bin/capsem"
test -f "$HOME/.capsem/assets/manifest.json"
grep -F {fresh_manifest_url} "$HOME/.capsem/assets/manifest-metadata.json"
grep -F '"package_version": "{package_version}"' "$HOME/.capsem/assets/manifest-metadata.json"
stable_manifest_sha=$(sha256sum "$HOME/.capsem/assets/manifest.json" | cut -d' ' -f1)
test -f "$HOME/.capsem/logs/install.log"
grep -F "event=manifest_source source={stable_manifest_url}" "$HOME/.capsem/logs/install.log"
grep -F '"package_version": "{package_version}"' "$HOME/.capsem/logs/install.log"
grep -Fq "event=manifest_installed" "$HOME/.capsem/logs/install.log"
if grep -Fq "event=assets_hydrated" "$HOME/.capsem/logs/install.log"; then
  echo "ERROR: package installer synchronously hydrated VM assets" >&2
  exit 1
fi
grep -F "event=service_install_invoked" "$HOME/.capsem/logs/install.log"
wait_for_assets "$EVIDENCE_DIR/assets-after-install.json"
check_update_log asset_update_complete {stable_manifest_url}
probe_installed_transition fresh-stable \
  {stable_manifest_url} {fresh_stable_channel} {package_version} \
  {shlex.quote(str(stable_package))} linux {shlex.quote(package_architecture)} {fresh_manifest_url}
dpkg-query -W -f='${{Version}}' capsem | grep -Fx {package_version}
CAPSEM_HOME="$HOME/.capsem" CAPSEM_RUN_DIR="$HOME/.capsem/run" CAPSEM_RELEASE_CHANNELS_URL="$release_channels_url" "$HOME/.capsem/bin/capsem" update --yes --channel nightly
grep -F {nightly_manifest_url} "$HOME/.capsem/assets/manifest-metadata.json"
grep -F '"package_version": "{package_version}"' "$HOME/.capsem/assets/manifest-metadata.json"
check_origin_channel nightly {nightly_manifest_url} false
check_update_log asset_update_complete {nightly_manifest_url}
probe_installed_transition channel-nightly \
  {nightly_manifest_url} nightly {package_version} \
  {shlex.quote(str(nightly_package))} linux {shlex.quote(package_architecture)}
CAPSEM_HOME="$HOME/.capsem" CAPSEM_RUN_DIR="$HOME/.capsem/run" CAPSEM_RELEASE_CHANNELS_URL="$release_channels_url" "$HOME/.capsem/bin/capsem" update --yes --channel stable
grep -F {stable_manifest_url} "$HOME/.capsem/assets/manifest-metadata.json"
grep -F '"package_version": "{package_version}"' "$HOME/.capsem/assets/manifest-metadata.json"
check_origin_channel stable {stable_manifest_url} false
check_update_log asset_update_complete {stable_manifest_url}
probe_installed_transition channel-stable-return \
  {stable_manifest_url} stable {package_version} \
  {shlex.quote(str(stable_package))} linux {shlex.quote(package_architecture)}
stable_manifest_sha_after_switch=$(sha256sum "$HOME/.capsem/assets/manifest.json" | cut -d' ' -f1)
test "$stable_manifest_sha" = "$stable_manifest_sha_after_switch"
CAPSEM_HOME="$HOME/.capsem" CAPSEM_RUN_DIR="$HOME/.capsem/run" "$HOME/.capsem/bin/capsem" update --assets --manifest {corp_manifest_url}
grep -F {corp_manifest_url} "$HOME/.capsem/assets/manifest-metadata.json"
grep -F '"package_version": "{package_version}"' "$HOME/.capsem/assets/manifest-metadata.json"
check_origin_channel corp {corp_manifest_url} true
check_update_log asset_update_complete {corp_manifest_url}
probe_installed_transition corporate \
  {corp_manifest_url} corp {package_version} \
  {shlex.quote(str(stable_package))} linux {shlex.quote(package_architecture)}
CAPSEM_HOME="$HOME/.capsem" CAPSEM_RUN_DIR="$HOME/.capsem/run" "$HOME/.capsem/bin/capsem" update --assets
grep -F {corp_manifest_url} "$HOME/.capsem/assets/manifest-metadata.json"
check_update_log asset_update_complete {corp_manifest_url}
set +e
CAPSEM_HOME="$HOME/.capsem" CAPSEM_RUN_DIR="$HOME/.capsem/run" CAPSEM_RELEASE_CHANNELS_URL="$release_channels_url" "$HOME/.capsem/bin/capsem" update --assets --channel nightly > "$HOME/.capsem/corp-escape.log" 2>&1
corp_escape_status=$?
set -e
test "$corp_escape_status" -ne 0
grep -F "corporate channel is locked" "$HOME/.capsem/corp-escape.log"
check_origin_channel corp {corp_manifest_url} true
dpkg-query -W -f='${{Version}}' capsem | grep -Fx {package_version}
set +e
CAPSEM_HOME="$HOME/.capsem" CAPSEM_RUN_DIR="$HOME/.capsem/run" "$HOME/.capsem/bin/capsem" update --assets --manifest {nightly_manifest_url} > "$HOME/.capsem/corp-repoint.log" 2>&1
corp_repoint_status=$?
set -e
test "$corp_repoint_status" -ne 0
grep -F "corporate channel is locked to" "$HOME/.capsem/corp-repoint.log"
check_origin_channel corp {corp_manifest_url} true
sudo apt-get remove --purge -y capsem || true
rm -rf "$HOME/.capsem"
curl -fsSL {install_script_url} | CAPSEM_CHANNEL=nightly CAPSEM_RELEASE_BASE_URL={release_base_url} sh
grep -F {fresh_nightly_manifest_url} "$HOME/.capsem/assets/manifest-metadata.json"
grep -F '"package_version": "{package_version}"' "$HOME/.capsem/assets/manifest-metadata.json"
probe_installed_transition final-nightly \
  {nightly_manifest_url} {fresh_nightly_channel} {package_version} \
  {shlex.quote(str(nightly_package))} linux {shlex.quote(package_architecture)} {fresh_nightly_manifest_url}
cp "$EVIDENCE_DIR/final-nightly-installed.json" {evidence_arg}
"""
    run(["bash", "-lc", script])


local_release_server = serve_release_root


if __name__ == "__main__":
    raise SystemExit(main())
