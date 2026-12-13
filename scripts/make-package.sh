#!/usr/bin/env bash
# Build the warp-local Arch package. Run inside the container (or on an Arch
# machine): copies the patch series next to the PKGBUILD and runs makepkg.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
pkgdir="$root/packaging/warp-local"

pin="$(tr -d '[:space:]' < "$root/upstream.lock")"
if ! grep -q "^_commit=${pin}\$" "$pkgdir/PKGBUILD"; then
    echo "PKGBUILD _commit does not match upstream.lock ($pin)" >&2
    exit 1
fi
rm -f "$pkgdir"/*.patch
cp "$root"/patches/*.patch "$pkgdir/"
cd "$pkgdir"
exec makepkg -f --noconfirm "$@"
