#!/usr/bin/env bash
# Build the zischt-server Arch package. Run inside the container (or on an
# Arch machine): archives server/ next to the PKGBUILD and runs makepkg. The
# package lands in packaging/zischt-server/.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
pkgdir="$root/packaging/zischt-server"

# The sources only (no build output), plus the repository's LICENSE (the plain AGPL
# text) and NOTICE for the package, and the test stand-in for claude.
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/server"
tar -C "$root/server" --exclude=./target -cf - . | tar -C "$stage/server" -xf -
cp "$root/LICENSE" "$root/NOTICE" "$stage/server/"
# The claude stand-in the server's tests run (../tools/fakeclaude from server/).
mkdir -p "$stage/tools/fakeclaude"
cp -p "$root/tools/fakeclaude/fakeclaude.py" "$stage/tools/fakeclaude/"
tar -C "$stage" -cf "$pkgdir/server-src.tar" server tools

cd "$pkgdir"
makepkg -f --noconfirm "$@"
