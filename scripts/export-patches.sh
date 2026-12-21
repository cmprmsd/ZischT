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
# A binary file change carries the new content and, as a second hunk, the
# old content (for reverse application). git am needs only the first, and
# the old contents of the replaced logo pictures would make the series some
# 20 MB larger, so the second hunk is dropped.
for f in "$root"/patches/*.patch; do
    awk '
        state == 0 { print; if ($0 == "GIT binary patch") state = 1; next }
        state == 1 { print; if ($0 == "") state = 2; next }
        state == 2 { if ($0 ~ /^(literal|delta) /) { state = 3; next } state = 0; print; next }
        state == 3 { if ($0 == "") state = 0; next }
    ' "$f" > "$f.tmp" && mv "$f.tmp" "$f"
done
ls "$root/patches"
