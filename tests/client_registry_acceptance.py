"""Install the published clients and use them against the real native service.

After a stable publication this reads the public registries. Before one, and
every night, `--rehearse-source` first publishes the same archives to a server
on this machine, so that every line here has run before a version is immutable.
"""

from __future__ import annotations

import argparse
import os
import sys
import tempfile
import time
from contextlib import nullcontext
from pathlib import Path

from capsem_builder.gate.config import load
from capsem_builder.release.tools.client_consumers import verify
from capsem_builder.release.tools.client_package_archives import collect
from capsem_builder.release.tools.client_publishers import publish
from capsem_builder.release.tools.client_registry import PUBLIC
from capsem_builder.release.tools.rehearsal_registry import rehearsal_registry

# The release job runs this file directly, so nothing else puts the repository
# root, which the service fixtures import from, on the path.
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary-dir", type=Path, required=True)
    parser.add_argument("--rehearse-source", default="", help="publish this commit's archives to a local server first")
    arguments = parser.parse_args()
    config = load(Path.cwd())
    binaries = arguments.binary_dir.resolve()
    for name in ("capsem-service", "capsem-gateway", "capsem-process", "capsem-tray", "capsem-ledger"):
        if not (binaries / name).is_file():
            raise ValueError(f"missing native release binary: {name}")
    os.environ.update(CAPSEM_RELEASE_BIN_DIR=str(binaries), CAPSEM_TRAY_HEADLESS="1")
    # Fixture constants must resolve the selected native cohort, never the
    # development target. No VM is needed to prove the polled service API.
    from helpers.service import ServiceInstance

    destination = rehearsal_registry() if arguments.rehearse_source else nullcontext(PUBLIC)
    with destination as registries, tempfile.TemporaryDirectory(prefix="capsem-client-assets-") as directory:
        if registries.rehearsal:
            packages = collect(config, arguments.rehearse_source)
            publish(config, packages, dict(os.environ, PYPI_TOKEN="rehearsal"), registries)
        service = ServiceInstance(assets_dir=Path(directory), sign_binaries=False)
        try:
            service.start()
            deadline = time.monotonic() + 15
            while not all((service.tmp_dir / name).is_file() for name in ("gateway.port", "gateway.token")):
                if time.monotonic() >= deadline:
                    raise RuntimeError("release gateway did not become ready")
                time.sleep(0.1)
            environment = dict(os.environ, CAPSEM_RUN_DIR=str(service.tmp_dir))
            verify(config, environment, registries)
        finally:
            service.stop()


if __name__ == "__main__":
    main()
