#!/usr/bin/env bash
# Fetch the pinned upstream Warp revision into upstream/.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
pin="$(tr -d '[:space:]' < "$root/upstream.lock")"
url="https://github.com/warpdotdev/warp.git"

if [[ ! -d "$root/upstream/.git" ]]; then
    git init -q -b local "$root/upstream"
    git -C "$root/upstream" remote add origin "$url"
    git -C "$root/upstream" config user.name "warp-local"
    git -C "$root/upstream" config user.email "warp-local@localhost"
fi
if ! git -C "$root/upstream" cat-file -e "${pin}^{commit}" 2>/dev/null; then
    git -C "$root/upstream" fetch -q --depth 1 origin "$pin"
fi
git -C "$root/upstream" cat-file -e "${pin}^{commit}"
