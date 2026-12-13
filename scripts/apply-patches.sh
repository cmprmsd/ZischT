#!/usr/bin/env bash
# Reset upstream/ to the pin on branch `local` and apply the patch series.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
pin="$(tr -d '[:space:]' < "$root/upstream.lock")"

"$root/scripts/fetch-upstream.sh"
git -C "$root/upstream" am --abort 2>/dev/null || true
git -C "$root/upstream" checkout -q -f -B local "$pin"
git -C "$root/upstream" clean -q -fd

shopt -s nullglob
for patch in "$root"/patches/*.patch; do
    echo "applying $(basename "$patch")"
    git -C "$root/upstream" am -q --3way "$patch"
done
