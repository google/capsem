#!/usr/bin/env bash
# Stage the candidate package and the pairing a binary release tests.
#
# The binary counterpart of stage-runtime-pairing.sh. Two jobs run it: the one
# that prepares the preview and the one that qualifies the binaries.
set -euo pipefail

: "${RELEASE_CHANNEL:?the channel under test is required}"
: "${BASELINE_CHANNEL:?the verified baseline channel is required}"
: "${GITHUB_ENV:?this stages the environment a later step reads}"

package=$(find release-test-package -maxdepth 1 -name '*.deb' -print -quit)
test -n "$package"
uv run --project build_system --frozen python build_system/packaging/linux/install-deb-runtime-dependencies.py "$package" --config config/gate.toml
before_package=$(uv run --project build_system --frozen python build_system/scripts/release/stage-release-test-inputs.py \
  --input-dir cache/target/binary-public-before/packages \
  --print-package-path)
uv run --project build_system --frozen python build_system/scripts/release/stage-release-test-inputs.py \
  --package-file "$package" \
  --binary-dir cache/target/cargo/debug
{
  echo "CAPSEM_RELEASE_PACKAGE=$PWD/$package"
  echo "CAPSEM_RELEASE_BIN_DIR=$PWD/cache/target/cargo/debug"
  echo "CAPSEM_RELEASE_INPUT_DIR=$PWD/cache/target/candidate-runtime-inputs"
  printf 'CAPSEM_RELEASE_CHANNEL=%s\nCAPSEM_RELEASE_BASELINE_CHANNEL=%s\n' "$RELEASE_CHANNEL" "$BASELINE_CHANNEL"
  echo "CAPSEM_RELEASE_TRANSITION=auto"
  echo "CAPSEM_RELEASE_BEFORE_MANIFEST=$PWD/cache/target/binary-public-before/runtime/manifest.json"
  echo "CAPSEM_RELEASE_AFTER_MANIFEST=$PWD/cache/target/binary-channel/$RELEASE_CHANNEL/manifest.json"
  echo "CAPSEM_RELEASE_BEFORE_PACKAGE=${before_package:+$PWD/$before_package}"
  echo "CAPSEM_RELEASE_BEFORE_INPUTS=$PWD/cache/target/binary-public-before/runtime"
  echo "CAPSEM_RELEASE_AFTER_INPUTS=$PWD/cache/target/candidate-runtime-inputs"
  echo "CAPSEM_TEST_BINARY=$PWD/cache/target/cargo/debug/capsem"
  echo "CAPSEM_TEST_ASSETS_DIR=$PWD/cache/target/assets"
} >> "$GITHUB_ENV"
