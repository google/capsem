#!/usr/bin/env bash
set -euo pipefail

mkdir -p records
previous=()
exists="$(sh images/ci/published.sh "$REGISTRY/catalog:$CHANNEL")"
if [ "$exists" = true ]; then
  digest="$(oras manifest fetch --descriptor "$REGISTRY/catalog:$CHANNEL" | jq -er .digest)"
  selected="$REGISTRY/catalog@$digest"
  oras pull --output previous "$selected"
  previous=(--previous previous/catalog.json)
  versions_digest="$(oras manifest fetch "$selected" | jq -r \
    '.config | select(.mediaType == "application/vnd.capsem.image-versions.v1+json") | .digest')"
  if [ -n "$versions_digest" ]; then
    oras blob fetch --output previous/image-versions.json "$REGISTRY/catalog@$versions_digest"
    previous+=(--previous-versions previous/image-versions.json)
  fi
elif [ "$CATALOG_ONLY" = true ]; then
  echo "metadata refresh requires an existing catalog" >&2
  exit 1
fi
changed="$(uv run --project build_system --frozen python images/ci/catalog.py --channel "$CHANNEL" \
  --registry "$REGISTRY" --records records "${previous[@]}" \
  --out catalog/catalog.json --versions-out catalog/image-versions.json)"
echo "changed=$changed" >> "$GITHUB_OUTPUT"
