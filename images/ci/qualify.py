"""Gate official evidence/index activation on the original native image/root.

Platform bytes already exist in the registry. This is not atomic publication:
failure leaves those immutable candidate bytes, but cannot advance the catalog.
The top-level gate owns its own machine lock, runtime, journal and teardown.
"""

from __future__ import annotations

import argparse
import json
import os
import stat
from pathlib import Path

from capsem_builder.cache.capacity import RequiredCapacity
from capsem_builder.cache.config import load_paths
from capsem_builder.cache.enforcement import enforce_repository
from capsem_builder.cache.leases import release_path, retain_generation
from capsem_builder.gate.boundedlease import leased
from capsem_builder.gate.config import load
from capsem_builder.gate.proc import Runner

from images.ci.catalog import descriptions
from tests.fixtures.oci import pinned_image, producer_evidence, published_root
from tests.fixtures.oci.native_candidates import contained, host_platform
from tests.fixtures.oci.native_transfer import capacity

ROOT = Path(__file__).resolve().parents[2]
PASSED, NOT_RUN = "passed", "not run"


def preflight(architecture: str) -> bool:
    """Whether this host can boot the image as a Capsem VM.

    GitHub's hosted ARM runners have no /dev/kvm. For arm64, and nothing else,
    that absence means the VM qualification is not run and is recorded as such.
    A device that is present but unusable is a broken host on either
    architecture, and amd64 always needs both.
    """
    if architecture not in ("arm64", "amd64") or host_platform() != "linux/" + architecture:
        raise ValueError("official qualification requires the actual native Linux architecture")
    if architecture == "arm64" and not Path("/dev/kvm").exists():
        return False
    for name in ("/dev/kvm", "/dev/vhost-vsock"):
        path = Path(name)
        if not path.exists():
            raise ValueError(f"official native qualification missing {name}")
        if not stat.S_ISCHR(path.stat().st_mode):
            raise ValueError(f"official native qualification requires character device {name}")
        if not os.access(path, os.R_OK | os.W_OK):
            raise ValueError(f"official native qualification requires read/write access to {name}")
    return True


def record(path: Path, architecture: str, digest: str, outcome: str) -> None:
    """The outcome as evidence for the generation and a line in the job summary."""
    path.write_text(json.dumps({
        "schema_version": 1,
        "platform": "linux/" + architecture,
        "subject": digest,
        "vm_qualification": outcome,
    }) + "\n")
    line = f"{architecture}: VM qualification {outcome}"
    print(line)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(line + "\n")


def qualify(config, image, architecture, repository, digest, output, *, runner=None) -> str:
    """Verify the original bytes, and boot them wherever this host can."""
    bootable = preflight(architecture)
    namespace = config.functional.reference_image.repository.rsplit("/", 1)[0]
    if image not in descriptions() or repository != namespace + "/" + image:
        raise ValueError("official qualification repository/image differs from the catalog")
    if published_root.DIGEST.fullmatch(digest) is None:
        raise ValueError("official qualification requires one immutable platform subject")
    settings = config.functional.reference_image
    paths = load_paths(config.root)
    stage = settings.cache_stage
    key = "official-" + image + "-" + digest.split(":")[1]
    layout = contained(paths.stage(stage), paths.stage(stage) / key)
    template = paths.policy.stages[stage].lease_template
    if template is None:
        raise ValueError("official qualification needs the existing generation lease")
    retain_generation(paths, stage, key)
    try:
        # Only finite admission/copy holds the machine; NEVER the child gate.
        with leased(("python", "-m", "images.ci.qualify"), config.root, os.environ, force=True):
            prepare(
                paths,
                stage,
                layout,
                output,
                repository,
                digest,
                architecture,
                settings.evidence_max_bytes,
            )
        # No outer machine lease, nested plan or --native-report: this ordinary
        # owner works on BOTH native arches; AMD transfer remains a separate rail.
        if bootable:
            (runner or Runner(config.root)).run(
                [
                    "uv",
                    "run",
                    "--project",
                    "build_system",
                    "--frozen",
                    "capsem-gate",
                    "image-qualify",
                    "--image",
                    image,
                    "--layout",
                    str(layout),
                    "--slow",
                ],
                cwd=config.root,
            )
        pinned_image.verify(layout, digest, "linux/" + architecture)
        # Refuse changed original root/evidence after qualification; never repack.
        producer_evidence.stage(
            layout, output, repository, architecture, maximum=settings.evidence_max_bytes
        )
        capacity(paths, stage)
        return PASSED if bootable else NOT_RUN
    finally:
        release_path(paths.stage(stage) / template.format(key=key))


def prepare(paths, stage, layout, output, repository, digest, architecture, maximum):
    platform = "linux/" + architecture
    raw, download = None, 0
    if layout.exists():
        pinned_image.verify(layout, digest, platform)
        subject = published_root.subject(layout)
    else:
        raw = pinned_image.download_intent(digest, repository=repository, maximum=maximum)
        manifest, _, download = pinned_image.manifest_intent(raw, digest, platform, maximum)
        subject = {"mediaType": manifest["mediaType"], "digest": digest, "size": len(raw)}
    incoming = download
    if not (layout / producer_evidence.DIRECTORY).exists():
        incoming += producer_evidence.required_bytes(
            subject, output, repository, architecture, maximum=maximum
        )
    required = RequiredCapacity(bytes=incoming, entries=0 if layout.exists() else 1)
    admitted = enforce_repository(
        paths,
        paths.policy,
        stage,
        reason="original official image/root qualification staging",
        required=required,
    )
    if admitted.violations:
        raise ValueError("official original bytes cannot fit: " + "; ".join(admitted.violations))
    capacity(paths, stage, required.bytes, required.entries)
    layout.parent.mkdir(parents=True, exist_ok=True)
    if raw is not None:
        pinned_image.pull(digest, platform, layout, repository=repository, original_manifest=raw)
    pinned_image.verify(layout, digest, platform)
    producer_evidence.stage(layout, output, repository, architecture, maximum=maximum)
    capacity(paths, stage)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--image")
    parser.add_argument("--arch", required=True, choices=("arm64", "amd64"))
    parser.add_argument("--repository")
    parser.add_argument("--digest")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--result", type=Path, help="where to write the outcome")
    parser.add_argument("--preflight", action="store_true")
    args = parser.parse_args(argv)
    if args.preflight:
        if any(
            value is not None
            for value in (args.image, args.repository, args.digest, args.output, args.result)
        ):
            parser.error("--preflight accepts only --arch")
        if not preflight(args.arch):
            print(f"no /dev/kvm: {args.arch} VM qualification will be recorded as {NOT_RUN}")
        return
    required = (args.image, args.repository, args.digest, args.output, args.result)
    if any(value is None for value in required):
        parser.error("qualification requires image, repository, digest, original output and result")
    outcome = qualify(
        load(ROOT), args.image, args.arch, args.repository, args.digest, args.output
    )
    record(args.result, args.arch, args.digest, outcome)


if __name__ == "__main__":
    main()
