"""Release-owned installed shell probes used by glow-up qualification."""

from __future__ import annotations

import argparse
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Callable
from pathlib import Path

from ...crypto import sha256
from .package_payload import deb_payload_files

HOST_BINARIES = (
    "capsem",
    "capsem-service",
    "capsem-process",
    "capsem-ledger",
    "capsem-proxy",
    "capsem-tui",
    "capsem-router",
    "capsem-mcp-aggregator",
    "capsem-mcp-builtin",
    "capsem-gateway",
    "capsem-tray",
    "capsem-admin",
    "capsem-mock-server",
    "capsem-bench-rs",
)


def packaged_host_binaries(deb: Path) -> tuple[str, ...]:
    """The host binaries an exact package ships, in HOST_BINARIES order.

    A transition installs an older package first, and binary sets change
    between releases: 0.6.3 shipped capsem-port-router, not capsem-router.
    Checking the current names against it failed on a binary that package
    never had, so each installed package is held to its own payload.
    """
    shipped = {
        Path(name).name
        for name in deb_payload_files(
            deb, select=lambda name: Path(name).parent.as_posix().endswith("usr/bin")
        )
    }
    return tuple(binary for binary in HOST_BINARIES if binary in shipped)


def packaged_manifest_metadata(deb: Path) -> dict[str, str]:
    """Return the future polling identity declared by an exact package.

    A package-ready run stages the exact publishable .deb rather than repacking
    it, so a fresh install records the channel identity built into that package.
    The hermetic server may redirect later channel transitions, but installation
    cannot rewrite this metadata or repoint the product at arbitrary HTTP input.
    """

    # Repacked and native packages use different prefixes. Select the one
    # package-owned metadata member without extracting executables or paths.
    found = deb_payload_files(
        deb, select=lambda name: name.endswith("/assets/manifest-metadata.json")
    )
    if len(found) != 1:
        raise SystemExit(
            f"package must declare exactly one manifest metadata, found {len(found)} in {deb}"
        )
    packaged = json.loads(next(iter(found.values())))
    url = packaged.get("manifest_url")
    channel = packaged.get("channel")
    if not isinstance(url, str) or not isinstance(channel, str):
        raise SystemExit(f"package manifest metadata declares no channel identity: {deb}")
    return {"manifest_url": url, "channel": channel}


def clear_accelerated_automatic_update_polling(
    run: Callable[[list[str]], None],
) -> None:
    """Keep pairing-only systemd manager state out of the next module."""

    run(
        [
            "systemctl",
            "--user",
            "unset-environment",
            "CAPSEM_AUTOMATIC_UPDATE_INITIAL_DELAY_SECS",
            "CAPSEM_AUTOMATIC_UPDATE_POLL_SECS",
        ]
    )


def prove_corporate_channel_lock(
    *,
    source: str,
    alternate_source: str,
    catalog_url: str,
    public_channel: str,
    manifest: Path,
    evidence: Path,
) -> None:
    """Apply and exercise an HTTPS corporate source with the installed CLI."""
    installed = Path.home() / ".capsem"
    expected_digest = sha256(manifest.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix=".capsem-corp-", dir=installed.parent) as root:
        home = Path(root)
        assets = home / "assets"
        shutil.copytree(installed / "assets", assets, symlinks=True)
        environment = {
            **os.environ,
            "CAPSEM_HOME": root,
            "CAPSEM_RUN_DIR": str(home / "run"),
            "CAPSEM_RELEASE_CHANNELS_URL": catalog_url,
        }

        def update(*arguments: str, rejection: str | None = None) -> None:
            result = subprocess.run(
                [str(installed / "bin" / "capsem"), "update", "--assets", *arguments],
                env=environment,
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
            )
            if rejection is None:
                if result.returncode != 0:
                    raise SystemExit(f"installed corporate update failed: {result.stderr}")
            elif result.returncode == 0 or rejection not in result.stderr:
                raise SystemExit(f"installed corporate channel failed to refuse the switch: {result.stderr}")
            metadata = json.loads((assets / "manifest-metadata.json").read_bytes())
            if (
                metadata.get("channel") != "corp"
                or metadata.get("channel_kind") != "corporate"
                or metadata.get("channel_locked") is not True
                or metadata.get("manifest_url") != source
                or sha256((assets / "manifest.json").read_bytes()).hexdigest() != expected_digest
            ):
                raise SystemExit("installed corporate channel identity or exact manifest changed")

        update("--manifest", source)
        update()
        update("--channel", public_channel, rejection="corporate channel is locked")
        update("--manifest", alternate_source, rejection="corporate channel is locked to")

    evidence.write_text(json.dumps({
        "source": source,
        "manifest_sha256": expected_digest,
        "refresh": "preserved",
        "public_channel_switch": "rejected",
        "alternate_manifest": "rejected",
    }, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def prove_installed_channel_check(
    *,
    channel: str,
    source: str,
    catalog_url: str,
    loopback_catalog_url: str,
    manifest: Path,
    package_version: str,
) -> dict[str, object]:
    """Check the selected HTTPS manifest without activating it."""
    installed = Path.home() / ".capsem"
    candidate_bytes = manifest.read_bytes()
    candidate_digest = sha256(candidate_bytes).hexdigest()
    candidate_runtime = json.loads(candidate_bytes)["runtime"]["revision"]
    authority_fields = (
        "origin", "manifest_url", "channel", "channel_kind", "channel_locked", "package_version"
    )
    with tempfile.TemporaryDirectory(prefix=".capsem-check-", dir=installed.parent) as root:
        home = Path(root)
        assets = home / "assets"
        assets.mkdir()
        local_manifest = assets / "manifest.json"
        metadata_path = assets / "manifest-metadata.json"
        for path in (local_manifest, metadata_path):
            shutil.copy2(installed / "assets" / path.name, path)
        installed_bytes = local_manifest.read_bytes()
        original = json.loads(metadata_path.read_bytes())
        environment = {
            **os.environ,
            "CAPSEM_HOME": root,
            "CAPSEM_RUN_DIR": str(home / "run"),
        }
        command = [str(installed / "bin" / "capsem"), "update", "--check", "--channel", channel]
        result = subprocess.run(
            command, env={**environment, "CAPSEM_RELEASE_CHANNELS_URL": catalog_url},
            capture_output=True, text=True, timeout=120, check=False,
        )
        if result.returncode != 0:
            raise SystemExit(f"installed check for {channel} failed: {result.stderr}")
        checked_bytes = metadata_path.read_bytes()
        checked = json.loads(checked_bytes)
        if (
            checked.get("checked_url") != source
            or checked.get("validation_status") != "valid"
            or checked.get("channel_hash") != candidate_digest
            or checked.get("latest_version") != package_version
            or checked.get("latest_assets") != candidate_runtime
            or any(checked.get(key) != original.get(key) for key in authority_fields)
            or local_manifest.read_bytes() != installed_bytes
        ):
            raise SystemExit(f"installed check did not report the exact {channel} manifest without applying it")
        rejected = subprocess.run(
            command, env={**environment, "CAPSEM_RELEASE_CHANNELS_URL": loopback_catalog_url},
            capture_output=True, text=True, timeout=30, check=False,
        )
        if (
            rejected.returncode == 0
            or "release authority requires HTTPS" not in rejected.stderr
            or metadata_path.read_bytes() != checked_bytes
            or local_manifest.read_bytes() != installed_bytes
        ):
            raise SystemExit("installed check did not reject the HTTP catalog with state intact")

    return {
        "manifest_url": source,
        "manifest_sha256": candidate_digest,
        "latest_version": package_version,
        "latest_assets": candidate_runtime,
        "installed_manifest_sha256": sha256(installed_bytes).hexdigest(),
        "http_catalog": "rejected",
    }


def prove_installed_manifest_digest_rejection(
    *, channel: str, catalog_url: str, declared_digest: str, served_digest: str
) -> dict[str, str]:
    """The packaged updater must reject a catalog-bound manifest before recording a check."""
    installed = Path.home() / ".capsem"
    with tempfile.TemporaryDirectory(prefix=".capsem-digest-", dir=installed.parent) as root:
        home = Path(root)
        assets = home / "assets"
        assets.mkdir()
        originals = {}
        for name in ("manifest.json", "manifest-metadata.json"):
            path = assets / name
            shutil.copy2(installed / "assets" / name, path)
            originals[path] = path.read_bytes()
        result = subprocess.run(
            [str(installed / "bin" / "capsem"), "update", "--check", "--channel", channel],
            env={
                **os.environ,
                "CAPSEM_HOME": root,
                "CAPSEM_RUN_DIR": str(home / "run"),
                "CAPSEM_RELEASE_CHANNELS_URL": catalog_url,
            },
            capture_output=True, text=True, timeout=120, check=False,
        )
        if result.returncode == 0 or "manifest SHA-256 mismatch" not in result.stderr:
            raise SystemExit(f"installed check did not reject the catalog manifest mismatch: {result.stderr}")
        if any(path.read_bytes() != content for path, content in originals.items()):
            raise SystemExit("installed check changed manifest state after the catalog manifest mismatch")

    return {
        "channel": channel,
        "catalog_url": catalog_url,
        "declared_manifest_sha256": declared_digest,
        "served_manifest_sha256": served_digest,
        "verdict": "rejected",
    }


def exact_installed_probe_shell(evidence_dir: Path) -> str:
    return f"""CAPSEM_BIN="$HOME/.capsem/bin/capsem"
CAPSEM_HOME_DIR="$HOME/.capsem"
EVIDENCE_DIR={shlex.quote(str(evidence_dir))}
mkdir -p "$EVIDENCE_DIR"
wait_for_service() {{
  for attempt in $(seq 1 90); do
    if CAPSEM_HOME="$CAPSEM_HOME_DIR" CAPSEM_RUN_DIR="$CAPSEM_HOME_DIR/run" \
      "$CAPSEM_BIN" status > "$EVIDENCE_DIR/service-status.txt" 2>&1 \
      && grep -Fq "Installed: true" "$EVIDENCE_DIR/service-status.txt" \
      && grep -Fq "Running:   true" "$EVIDENCE_DIR/service-status.txt" \
      && grep -Fq "Service:   ok" "$EVIDENCE_DIR/service-status.txt" \
      && grep -Fq "Gateway:   ok" "$EVIDENCE_DIR/service-status.txt"; then
      return 0
    fi
    sleep 2
  done
  cat "$EVIDENCE_DIR/service-status.txt" >&2 || true
  systemctl --user status capsem.service --no-pager -l >&2 || true
  journalctl --user-unit capsem.service --no-pager -n 200 >&2 || true
  return 1
}}
wait_for_assets() {{
  output="$1"
  for attempt in $(seq 1 180); do
    if CAPSEM_HOME="$CAPSEM_HOME_DIR" CAPSEM_RUN_DIR="$CAPSEM_HOME_DIR/run" \
      "$CAPSEM_BIN" assets status --json > "$output" \
      && python3 - "$output" <<'PY'
import json
from pathlib import Path
import sys

status = json.loads(Path(sys.argv[1]).read_text())
raise SystemExit(0 if status.get("ready") and not status.get("downloading") else 1)
PY
    then
      return 0
    fi
    sleep 1
  done
  echo "ERROR: assets did not settle after $attempt polls" >&2
  cat "$output" >&2 || true
  systemctl --user status capsem.service --no-pager -l >&2 || true
  journalctl --user-unit capsem.service --no-pager -n 200 >&2 || true
  return 1
}}
check_binary_versions() {{
  expected="$1"
  artifact="$2"
  binaries=$({shlex.quote(sys.executable)} -c 'import sys; from pathlib import Path; from capsem_builder.release.tools.release_installed_probe import packaged_host_binaries; print(" ".join(packaged_host_binaries(Path(sys.argv[1]))))' "$artifact")
  test -n "$binaries"
  for binary in $binaries; do
    test -x "$CAPSEM_HOME_DIR/bin/$binary"
    if [ "$binary" = capsem ]; then
      "$CAPSEM_HOME_DIR/bin/$binary" version
    else
      "$CAPSEM_HOME_DIR/bin/$binary" --version
    fi > "$EVIDENCE_DIR/$binary.version" 2>&1
    grep -F "$expected" "$EVIDENCE_DIR/$binary.version"
  done
}}
probe_installed_transition() {{
  label="$1"
  manifest_url="$2"
  channel="$3"
  package_version="$4"
  artifact="$5"
  platform="$6"
  architecture="$7"
  metadata_manifest_url="${{8:-$manifest_url}}"
  wait_for_service
  check_binary_versions "$package_version" "$artifact"
  dpkg-query -W -f='${{Version}}' capsem | grep -Fx "$package_version"
  {shlex.quote(sys.executable)} build_system/scripts/release/verify-installed-release.py \
    --capsem "$CAPSEM_BIN" \
    --capsem-home "$CAPSEM_HOME_DIR" \
    --manifest-url "$manifest_url" \
    --metadata-manifest-url "$metadata_manifest_url" \
    --channel "$channel" \
    --package-version "$package_version" \
    --artifact "$artifact" \
    --platform "$platform" \
    --architecture "$architecture" \
    --evidence-out "$EVIDENCE_DIR/$label-installed.json"
  doctor_log="$EVIDENCE_DIR/$label-doctor.log"
  failed_process_logs="$EVIDENCE_DIR/$label-failed-process-logs.txt"
  service_evidence="$EVIDENCE_DIR/$label-service-logs.txt"
  if ! CAPSEM_HOME="$CAPSEM_HOME_DIR" CAPSEM_RUN_DIR="$CAPSEM_HOME_DIR/run" \
    "$CAPSEM_BIN" doctor > "$doctor_log" 2>&1; then
    : > "$failed_process_logs"
    while IFS= read -r process_log; do
      printf '\n===== %s =====\n' "$process_log" >> "$failed_process_logs"
      tail -n 200 "$process_log" >> "$failed_process_logs" 2>&1 || true
    done < <(
      find "$CAPSEM_HOME_DIR/run/sessions" -type f -name process.log \
        -path "*-failed-*" -print 2>> "$failed_process_logs" || true
    )
    : > "$service_evidence"
    while IFS= read -r service_log; do
      printf '\n===== %s =====\n' "$service_log" | tee -a "$service_evidence" >&2
      tail -n 200 "$service_log" | tee -a "$service_evidence" >&2 || true
    done < <(service_logs)
    cat "$doctor_log" >&2
    cat "$failed_process_logs" >&2
    systemctl --user status capsem.service --no-pager -l >&2 || true
    journalctl --user-unit capsem.service --no-pager -n 200 >&2 || true
    return 1
  fi
  printf '%s\n' '{{"schema":"capsem.installed_doctor.v1","passed":true}}' \
    > "$EVIDENCE_DIR/$label-doctor.json"
  {shlex.quote(sys.executable)} build_system/scripts/build/run-installed-winterfell.py \
    --bin-dir "$CAPSEM_HOME_DIR/bin" \
    --assets-dir "$CAPSEM_HOME_DIR/assets" \
    --image-layout "${{CAPSEM_REFERENCE_IMAGE_LAYOUT:?the installed proof boots the reference image: set CAPSEM_REFERENCE_IMAGE_LAYOUT}}" \
    --evidence-out "$EVIDENCE_DIR/$label-winterfell.json"
}}
observe_update_transition() {{
  kind="$1"
  result="$2"
  source="$3"
  candidate_manifest_sha="$4"
  after_line="$5"
  evidence_out="$6"
  previous_manifest_sha="${{7:-}}"
  command=(
    {shlex.quote(sys.executable)} build_system/scripts/release/release_transition.py
    --audit-log "$CAPSEM_HOME_DIR/logs/update.log"
    --after-line "$after_line"
    --kind "$kind"
    --result "$result"
    --source "$source"
    --candidate-manifest-sha256 "$candidate_manifest_sha"
    --timeout-seconds 180
    --evidence-out "$evidence_out"
  )
  if [ -n "$previous_manifest_sha" ]; then
    command+=(--previous-manifest-sha256 "$previous_manifest_sha")
  fi
  "${{command[@]}}" || {{
    dump_update_diagnostics "$kind $result"
    return 1
  }}
}}
# Path and size of every installed runtime file: a rejected candidate must not
# add, drop or resize one. The manifest is compared byte for byte by its caller,
# and the metadata records the rejection itself, so neither belongs here.
installed_runtime_digest() {{
  find "$CAPSEM_HOME_DIR/assets" -type f -not -name 'manifest*.json' -printf '%P %s\\n' \
    | sort \
    | sha256sum \
    | cut -d' ' -f1
}}
# A rejection proof has two ways to fail and they mean opposite things: the
# service saw the tampered manifest and installed it anyway, or it never saw
# it. Attempt 37 waited three minutes on the second and reported the first.
# Checking the wire first makes the timeout say which.
assert_manifest_served() {{
  url="$1"
  expected="$2"
  what="$3"
  actual=$(curl -fsSL "$url" | sha256sum | cut -d' ' -f1) || {{
    echo "FATAL: $what: cannot fetch $url" >&2
    return 1
  }}
  if [ "$actual" != "$expected" ]; then
    echo "FATAL: $what was never served." >&2
    echo "  $url returns sha256=$actual" >&2
    echo "  the staged candidate is    sha256=$expected" >&2
    echo "  So this is a staging failure, not a refusal to reject." >&2
    return 1
  fi
}}
service_logs() {{
  # `service.log` and `service.<date>.log`, never `services.log` -- the same
  # membership test `capsem_core::telemetry::log_stream_files` applies. A bare
  # `service*.log` also matches a neighbouring stream, which would let an
  # unrelated file satisfy a rejection proof.
  ls -1t "$CAPSEM_HOME_DIR/run/service.log" \
         "$CAPSEM_HOME_DIR/run"/service.*.log 2>/dev/null || true
}}
# Everything a reader needs to tell the failure modes apart, printed once on
# the way out: whether the polling loop started at all and on what schedule,
# what it decided each cycle, whether systemd thinks the unit is up, and the
# service's own log. Not knowing which of these was true is what made the
# last failure unreadable.
dump_update_diagnostics() {{
  what="$1"
  echo "=== $what did not happen; diagnostics follow ===" >&2
  echo "--- automatic update loop decisions ---" >&2
  # shellcheck disable=SC2046
  grep -F "automatic release" $(service_logs) 2>&1 | tail -40 >&2 || true
  echo "--- service log tail ---" >&2
  echo "service logs found: $(service_logs | tr '\n' ' ')" >&2
  # shellcheck disable=SC2046
  tail -80 $(service_logs) >&2 2>&1 || echo "no service log under $CAPSEM_HOME_DIR/run" >&2
  echo "--- update log ---" >&2
  tail -40 "$CAPSEM_HOME_DIR/logs/update.log" >&2 2>&1 || true
  echo "--- systemd unit ---" >&2
  systemctl --user status capsem.service --no-pager -l >&2 2>&1 || true
  echo "--- unit environment ---" >&2
  systemctl --user show-environment >&2 2>&1 || true
  echo "--- journal (systemd's own view) ---" >&2
  journalctl --user-unit capsem.service --no-pager -n 200 -o cat >&2 2>&1 || true
}}
"""


def prove_installed_package(package: Path, *, manifest_url: str, evidence_dir: Path) -> None:
    """Verify an already installed exact package and boot its real guests."""
    identity = packaged_manifest_metadata(package)

    def field(name: str) -> str:
        return subprocess.run(
            ["dpkg-deb", "-f", str(package), name], check=True, capture_output=True, text=True
        ).stdout.strip()

    probe = shlex.join([
        "probe_installed_transition", "installed-package", manifest_url, identity["channel"],
        field("Version"), str(package), "linux", field("Architecture"), identity["manifest_url"],
    ])
    script = f"""set -euo pipefail
{exact_installed_probe_shell(evidence_dir / "installed-package")}
wait_for_assets "$EVIDENCE_DIR/assets-after-install.json"
{probe}
"""
    subprocess.run(["bash", "-lc", script], check=True)


def main() -> None:
    parser = argparse.ArgumentParser(description="Boot real guests from the installed package.")
    parser.add_argument("--package", required=True, type=Path)
    parser.add_argument("--manifest-url", required=True)
    parser.add_argument("--evidence-dir", required=True, type=Path)
    args = parser.parse_args()
    prove_installed_package(
        args.package, manifest_url=args.manifest_url, evidence_dir=args.evidence_dir
    )


if __name__ == "__main__":
    main()
