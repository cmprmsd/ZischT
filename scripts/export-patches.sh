#!/usr/bin/env bash
# Regenerate patches/ from the commits on upstream's `local` branch above the pin.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
pin="$(tr -d '[:space:]' < "$root/upstream.lock")"

if [[ -n "$(git -C "$root/upstream" status --porcelain)" ]]; then
    echo "upstream/ has uncommitted changes; commit them first" >&2
    exit 1
fi
rm -f "$root"/patches/*.patch
git -C "$root/upstream" format-patch -q --zero-commit --no-signature -N \
    -o "$root/patches" "${pin}..local"
ls "$root/patches"
