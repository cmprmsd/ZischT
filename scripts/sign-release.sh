#!/usr/bin/env bash
# Sign the release files in a directory and write their checksums.
# Usage: PACKAGE_SIGNING_KEY=... sign-release.sh <directory> [public-key.asc]
#
# With the armored private key (no passphrase) in PACKAGE_SIGNING_KEY:
#   *.rpm           signed in place (rpmsign)
#   *.pkg.tar.zst   a binary detached signature beside each, <file>.sig, which
#                   is what pacman fetches for an URL
#   SHA256SUMS      over all files, with the armored signature SHA256SUMS.asc
# Without it only SHA256SUMS is written, with a notice, and the exit code is 0.
#
# The key goes from the environment into a private temporary GNUPGHOME through
# a pipe of this shell: it is on no command line, in no output and in no other
# file, and no program started here gets it in its environment. It must be the
# key whose public part is packaging/zischt-signing-key.asc (or the second
# argument, for tests).
set -euo pipefail
set +x
key="${PACKAGE_SIGNING_KEY:-}"
unset PACKAGE_SIGNING_KEY
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
dir="$(cd "${1:?usage: sign-release.sh <directory> [public-key.asc]}" && pwd)"
public="$(realpath "${2:-$here/../packaging/zischt-signing-key.asc}")"
shopt -s nullglob

# Every release file. The signatures of an earlier run are made again.
cd "$dir"
rm -f -- ./*.sig SHA256SUMS SHA256SUMS.asc
packages=(*.pkg.tar.zst *.deb *.rpm)
(( ${#packages[@]} )) || { echo "sign-release: no packages in $dir" >&2; exit 1; }

if [[ -z "$key" ]]; then
    echo "::warning title=Unsigned release::The secret PACKAGE_SIGNING_KEY is not set: the packages and SHA256SUMS are published without signatures."
    sha256sum -- "${packages[@]}" > SHA256SUMS
    cat SHA256SUMS
    exit 0
fi

GNUPGHOME="$(mktemp -d "${RUNNER_TEMP:-/tmp}/zischt-sign.XXXXXXXX")"
export GNUPGHOME
trap 'gpgconf --kill all >/dev/null 2>&1 || true; rm -rf -- "${GNUPGHOME:?}"' EXIT
chmod 700 "$GNUPGHOME"

# Primary key fingerprints in gpg's machine-readable listing on stdin.
fingerprints() { awk -F: '$1 == "pub" || $1 == "sec" { primary = 1 } $1 == "fpr" && primary { print $10; primary = 0 }'; }

# gpg's messages are kept back: only whether it worked is said.
if ! printf '%s\n' "$key" | gpg --batch --quiet --import >/dev/null 2>&1; then
    echo "sign-release: PACKAGE_SIGNING_KEY holds no key gpg can import" >&2
    exit 1
fi
unset key
signer="$(gpg --batch --with-colons --list-secret-keys | fingerprints)"
expected="$(gpg --batch --with-colons --show-keys "$public" | fingerprints)"
if [[ -z "$expected" || "$signer" != "$expected" ]]; then
    echo "sign-release: the secret key is not the one of $(basename "$public") ($expected)" >&2
    exit 1
fi
echo "Signing with $signer"

for file in *.rpm; do
    # Where gpg is differs between what rpm expects and the distributions.
    rpmsign --define "__gpg $(command -v gpg)" --define "_gpg_name $signer" \
        --define "_gpg_digest_algo sha256" --addsign "$file" >/dev/null
done
for file in *.pkg.tar.zst; do
    gpg --batch --quiet --local-user "$signer" --no-armor --output "$file.sig" --detach-sign "$file"
done
sha256sum -- "${packages[@]}" *.sig > SHA256SUMS
gpg --batch --quiet --local-user "$signer" --armor --output SHA256SUMS.asc --detach-sign SHA256SUMS

# Check what was made, with the public key alone.
verify="$GNUPGHOME/verify"
mkdir -m 700 "$verify"
gpg --homedir "$verify" --batch --quiet --import "$public"
for file in *.sig; do gpg --homedir "$verify" --batch --quiet --verify "$file" "${file%.sig}" 2>/dev/null; done
gpg --homedir "$verify" --batch --quiet --verify SHA256SUMS.asc SHA256SUMS 2>/dev/null
rpmdb="$GNUPGHOME/rpmdb"
mkdir "$rpmdb"
rpm --dbpath "$rpmdb" --import "$public"
for file in *.rpm; do rpm --dbpath "$rpmdb" -K "$file" | grep -q 'digests signatures OK$'; done
gpgconf --homedir "$verify" --kill all >/dev/null 2>&1 || true
sha256sum --quiet -c SHA256SUMS
echo "All signatures verify."
cat SHA256SUMS
