#!/usr/bin/env bash
# Accept a prepared preview only when all it holds is small files under
# qualification/.
#
# The host runs a top-level `_worker.js` and obeys top-level `_headers` and
# `_redirects`, so nothing else may stand beside that directory. The size limit
# keeps real packages off a public preview.
set -euo pipefail

prepared=${1:?prepared site directory is required}
limit_kib=4096
unexpected=$(
    find "$prepared" -mindepth 1 -maxdepth 1 ! -name qualification
    find "$prepared" -mindepth 1 ! -type d ! -type f
)
if [[ -n "$unexpected" ]]; then
    printf 'preview holds more than qualification files:\n%s\n' "$unexpected" >&2
    exit 1
fi
if [[ ! -d "$prepared/qualification" || -z "$(find "$prepared/qualification" -type f -name '*.json' -print -quit)" ]]; then
    echo "preview holds no qualification metadata" >&2
    exit 1
fi
size_kib=$(find "$prepared" -type f -printf '%s\n' | awk '{ total += $1 } END { print int((total + 1023) / 1024) }')
if ((size_kib > limit_kib)); then
    echo "preview is $size_kib KiB; qualification metadata is at most $limit_kib KiB" >&2
    exit 1
fi
