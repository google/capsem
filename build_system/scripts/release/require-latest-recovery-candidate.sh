#!/usr/bin/env bash
# Refuse to republish a failed run once its channel has moved on.
#
# usage: require-latest-recovery-candidate.sh LATEST_SOURCE CANDIDATE_DIR
#
# The channel's newest source manifest must be the one this run was built from
# (nothing published since) or the run's own (it stopped after persisting it).
# Anything else is a later release, which this older one would undo.
set -euo pipefail

latest="$1"
candidate="$2"
test -s "$latest"
test -s "$candidate/manifest.before.json"
test -s "$candidate/manifest.json"
if cmp -s "$latest" "$candidate/manifest.before.json" || cmp -s "$latest" "$candidate/manifest.json"; then
  exit 0
fi
echo "::error::the channel has a newer release than this failed run; publish a new release instead" >&2
exit 1
