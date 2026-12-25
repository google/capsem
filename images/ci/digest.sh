#!/bin/sh
# Print the digest of a reference this job just pushed.
#
# GHCR can answer "not found" for a moment after it accepts a push, so only
# that answer is asked again, for up to WAIT_SECONDS. Anything else fails.
# Usage: images/ci/digest.sh <reference>
set -eu

reference="${1:?usage: images/ci/digest.sh <reference>}"
waited=0
while :; do
    # Assigned on its own so that a refused lookup ends the script.
    found="$(sh "$(dirname "$0")/published.sh" "$reference")"
    [ "$found" = true ] && break
    if [ "$waited" -ge "${WAIT_SECONDS:-60}" ]; then
        echo "$reference was pushed but is still not found" >&2
        exit 1
    fi
    sleep 5
    waited=$((waited + 5))
done
oras manifest fetch --descriptor "$reference" | jq -er .digest
