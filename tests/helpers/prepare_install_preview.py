"""Prepare the source install suite's exact pairing and HTTPS test publisher."""

import argparse
import shlex
from pathlib import Path
from urllib.parse import urlsplit

from capsem_builder.gate.config import load
from capsem_builder.gate.content import RuntimeContent
from capsem_builder.gate.sourcecommit import SourceCommit
from capsem_builder.gate.versions import workspace_version
from capsem_builder.release.tools.local_release_glowup import main as glowup
from capsem_builder.release.tools.local_release_glowup import run

from .install_update_publisher import write_publisher


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-commit", required=True, type=SourceCommit)
    parser.add_argument("--work-dir", required=True, type=Path)
    parser.add_argument("--preview-url", required=True)
    args = parser.parse_args()

    config = load(Path.cwd())
    version = workspace_version(config.root)
    package = (
        config.path(config.outputs.packages) / f"Capsem_{version}_{config.host_arch().dpkg}.deb"
    )
    assets = RuntimeContent.standalone(config).assets
    work = args.work_dir.resolve()
    work.mkdir(parents=True)
    payload = work / "package"
    run(["dpkg-deb", "--extract", str(package), str(payload)])

    glowup(
        [
            "--input-deb",
            str(package),
            "--bin-dir",
            str(payload / "usr/bin"),
            "--assets-dir",
            str(assets),
            "--source-commit",
            str(args.source_commit),
            "--work-dir",
            str(work / "graph"),
            "--evidence-dir",
            str(work / "evidence"),
            "--stage-install-inputs",
            str(work / "inputs"),
            "--package-ready",
            "--skip-install",
        ]
    )

    stable = work / "inputs/stable"
    nightly = work / "inputs/nightly"
    fields = {
        "release-channel": ("channel", "nightly"),
        "release-baseline-channel": ("baseline_channel", "stable"),
        "release-transition": ("transition", "auto"),
        "before-manifest": ("before_manifest", str(stable / config.install.manifest_name)),
        "after-manifest": ("after_manifest", str(nightly / config.install.manifest_name)),
        "before-release-inputs": ("before_release_inputs", str(stable)),
        "after-release-inputs": ("after_release_inputs", str(nightly)),
        "before-package": ("before_package", str(package)),
    }
    pairing = [token for flag, (_, value) in fields.items() for token in (f"--{flag}", value)]
    glowup(
        [
            "--input-deb",
            str(package),
            "--prepare-preview",
            str(work / "replay"),
            "--preview-url",
            args.preview_url,
            *pairing,
        ]
    )

    update_path = config.install.preview.update_path
    update_url = urlsplit(args.preview_url)._replace(path=update_path).geturl()
    write_publisher(work / "publisher" / update_path.lstrip("/"), update_url)

    settings = config.modules.release_pairing
    with (work / "pairing.env").open("x", encoding="utf-8") as environment:
        for setting, value in fields.values():
            environment.write(f"export {getattr(settings, setting)}={shlex.quote(value)}\n")


if __name__ == "__main__":
    main()
