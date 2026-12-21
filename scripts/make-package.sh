#!/usr/bin/env bash
# Build the zischt Arch package. Run inside the container (or on an Arch
# machine): copies the patch series, the icons (branding/out/) and the
# repository's LICENSE and NOTICE next to the PKGBUILD and runs makepkg.
# Copies left from an earlier run are deleted first, so the package is always
# built from the current patches/ (the PKGBUILD takes every *.patch beside it).
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
pkgdir="$root/packaging/zischt"

pin="$(tr -d '[:space:]' < "$root/upstream.lock")"
if ! grep -q "^_commit=${pin}\$" "$pkgdir/PKGBUILD"; then
    echo "PKGBUILD _commit does not match upstream.lock ($pin)" >&2
    exit 1
fi
rm -f "$pkgdir"/*.patch "$pkgdir"/zischt-*.png "$pkgdir"/LICENSE "$pkgdir"/NOTICE
cp "$root"/patches/*.patch "$pkgdir/"
cp "$root"/branding/out/zischt-*.png "$pkgdir/"
cp "$root"/LICENSE "$root"/NOTICE "$pkgdir/"
cd "$pkgdir"
exec makepkg -f --noconfirm "$@"
