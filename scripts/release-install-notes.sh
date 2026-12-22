#!/usr/bin/env bash
# Print the installation part of the release notes (Markdown) for the files
# in a directory. Usage: release-install-notes.sh <tag> <owner/repo> <directory>
set -euo pipefail
tag="${1:?usage: release-install-notes.sh <tag> <owner/repo> <directory>}"
repo="${2:?owner/repo}"
cd "${3:?directory}"
base="https://github.com/$repo/releases/download/$tag"
key="https://raw.githubusercontent.com/$repo/main/packaging/zischt-signing-key.asc"
fingerprint=1051A75D7760602DDB6B0D413E500F5FC23A33E3
shopt -s nullglob

# The files of the terminal and the server with this ending.
pair() { local both=(zischt[-_][0-9]*"$1" zischt-server[-_][0-9]*"$1"); (( ${#both[@]} == 2 )) && printf '%s\n' "${both[@]}"; }

signed=no
[[ -f SHA256SUMS.asc ]] && signed=yes

if files="$(pair .pkg.tar.zst)"; then
    mapfile -t files <<< "$files"
    printf '**Arch Linux**, from the downloaded files:\n\n```sh\nsudo pacman -U %s %s\n```\n\n' "${files[@]}"
    if [[ "$signed" == yes ]]; then
        printf 'or by address, which checks the signatures. The key is imported once:\n\n```sh\n'
        printf 'curl -fsSLO %s\nsudo pacman-key --add zischt-signing-key.asc\nsudo pacman-key --lsign-key %s\n' "$key" "$fingerprint"
        printf 'sudo pacman -U %s/%s \\\n  %s/%s\n```\n\n' "$base" "${files[0]}" "$base" "${files[1]}"
    fi
fi
if files="$(pair .deb)"; then
    mapfile -t files <<< "$files"
    printf '**Debian 12 and 13, Ubuntu 24.04**, from the downloaded files:\n\n```sh\nsudo apt install ./%s ./%s\n```\n\n' "${files[@]}"
fi
if files="$(pair .rpm)"; then
    mapfile -t files <<< "$files"
    printf '**Fedora**:\n\n```sh\n'
    check=""
    if [[ "$signed" == yes ]]; then
        printf 'sudo rpm --import %s\n' "$key"
        # dnf checks no package given by address or file name without this.
        check="--setopt=localpkg_gpgcheck=1 "
    fi
    printf 'sudo dnf install %s%s/%s \\\n  %s/%s\n```\n\n' "$check" "$base" "${files[0]}" "$base" "${files[1]}"
fi
if [[ "$signed" == yes ]]; then
    printf '**Check the downloads** (signing key `%s`):\n\n```sh\n' "$fingerprint"
    printf 'curl -fsSL %s | gpg --import\ngpg --verify SHA256SUMS.asc SHA256SUMS && sha256sum --ignore-missing -c SHA256SUMS\n```\n' "$key"
else
    printf 'The files of this release are not signed; `SHA256SUMS` holds their checksums.\n'
fi
