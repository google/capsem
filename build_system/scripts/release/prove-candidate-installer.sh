#!/usr/bin/env bash
set -euo pipefail

if (($# != 4)); then
  echo "usage: $0 <candidate-dist> <https-origin> <channel> <expected-version>" >&2
  exit 2
fi

candidate_dist=$1
origin=${2%/}
channel=$3
expected_version=$4
manifest="$candidate_dist/assets/$channel/manifest.json"
test -s "$manifest"
# A released binary takes its release list only over HTTPS, from a host whose
# certificate is publicly trusted, so a server on this machine proves nothing.
case "$origin" in
  https://*) ;;
  *)
    echo "candidate origin must be public HTTPS: $origin" >&2
    exit 2
    ;;
esac

candidate_manifest="$origin/assets/$channel/manifest.json"
served=$(mktemp)
trap 'rm -f "$served"' EXIT
# A new preview takes a moment to reach every edge.
for attempt in $(seq 1 30); do
  if curl -fsS "$candidate_manifest" -o "$served" && cmp "$manifest" "$served"; then
    break
  fi
  if ((attempt == 30)); then
    echo "candidate origin does not serve the exact manifest: $candidate_manifest" >&2
    exit 1
  fi
  sleep 2
done
docker run --rm \
  -e CAPSEM_MANIFEST_URL="$candidate_manifest" \
  -e CAPSEM_CHANNEL="$channel" \
  -e EXPECTED_VERSION="$expected_version" \
  ubuntu:24.04 bash -lc '
    set -euo pipefail
    export DEBIAN_FRONTEND=noninteractive
    apt-get update
    apt-get install -y ca-certificates curl sudo
    useradd -m -s /bin/bash capsemtest
    printf "%s\n" "capsemtest ALL=(ALL) NOPASSWD:ALL" >/etc/sudoers.d/capsemtest
    chmod 0440 /etc/sudoers.d/capsemtest
    su capsemtest -c "curl -fsSL https://capsem.org/install.sh | CAPSEM_MANIFEST_URL=$CAPSEM_MANIFEST_URL CAPSEM_CHANNEL=$CAPSEM_CHANNEL sh"
    dpkg-query -W -f="\${Version}" capsem | grep -Fx "$EXPECTED_VERSION"
    su capsemtest -c "\$HOME/.capsem/bin/capsem --version" | grep -F "$EXPECTED_VERSION"
  '
