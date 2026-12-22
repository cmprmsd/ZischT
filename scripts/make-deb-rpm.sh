#!/usr/bin/env bash
# Build the .deb and .rpm packages of the terminal and the server.
#   ZISCHT_BUILD_DISTRO=debian scripts/in-container.sh scripts/make-deb-rpm.sh [zischt|zischt-server]...
# Without a name both are built. The packages land in build/packages/.
#
# One build on Debian 12 serves all: Debian 12 and 13, Ubuntu 24.04, Fedora.
# What is built with which options and what is installed where is defined once,
# in packaging/<name>/PKGBUILD: this script does what makepkg does with it
# (sources, prepare, build, package) and packs the resulting tree, so the
# packages hold the same files as the Arch ones. Differences: the .deb has the
# licences under /usr/share/doc/<name>/, where Debian expects them, and check()
# is not run (the Arch job runs the same tests on the same source).
#
# The packages add no repository, key, timer or service start. Their only
# maintainer script prints the text of packaging/<name>/<name>.install.
#
# ZISCHT_REUSE_BUILD=1 packs the build output of the previous run again.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$root/packaging/deb-rpm/metadata.sh"
out="$root/build/packages"
work_root="${ZISCHT_DEB_WORK:-/target/deb-rpm}"
maintainer='ZischT authors <73472903+cmprmsd@users.noreply.github.com>'

names=("$@")
(( ${#names[@]} )) || names=(zischt zischt-server)
for name in "${names[@]}"; do
    [[ "$name" == zischt || "$name" == zischt-server ]] \
        || { echo "usage: make-deb-rpm.sh [zischt|zischt-server]..." >&2; exit 2; }
done
[[ "$(dpkg --print-architecture)" == amd64 ]] || { echo "make-deb-rpm: x86_64 only" >&2; exit 1; }
mkdir -p "$out"

# What makepkg offers to a PKGBUILD's functions.
error() { echo "==> ERROR: $*" >&2; }

# The sources in $srcdir, as makepkg puts them there.
stage_zischt() {
    local pin
    pin="$(tr -d '[:space:]' < "$root/upstream.lock")"
    [[ "$pin" == "$_commit" ]] || { error "PKGBUILD _commit does not match upstream.lock"; return 1; }
    cp "$startdir/org.zischt.ZischT.desktop" "$root/LICENSE" "$root/NOTICE" \
        "$root"/branding/out/zischt-*.png "$srcdir/"
    if [[ ! -d "$srcdir/warp/.git" ]]; then
        git init -q "$srcdir/warp"
        git -C "$srcdir/warp" remote add origin "$_upstream_url.git"
    fi
    if ! git -C "$srcdir/warp" cat-file -e "$pin^{commit}" 2>/dev/null; then
        git -C "$srcdir/warp" fetch -q --depth 1 origin "$pin"
    fi
    git -C "$srcdir/warp" am --abort 2>/dev/null || true
    git -C "$srcdir/warp" checkout -q -f --detach "$pin"
    git -C "$srcdir/warp" clean -q -fdx
}

stage_zischt-server() {
    rm -rf "${srcdir:?}/server"
    mkdir -p "$srcdir/server"
    tar -C "$root/server" --exclude=./target -cf - . | tar -C "$srcdir/server" -xf -
    cp "$root/LICENSE" "$root/NOTICE" "$srcdir/server/"
    cp "$startdir/zischt-server.service" "$srcdir/"
    grep -qx "version = \"$pkgver\"" "$srcdir/server/Cargo.toml" \
        || { error "server/Cargo.toml and the PKGBUILD name different versions"; return 1; }
}

# The hint of an .install file ($2) as shell script. $1 is the condition that
# tells an upgrade from a first installation.
hint_script() {
    local is_upgrade="$1" file="$2" first upgrade
    first="$(source "$file"; post_install)"
    upgrade="$(source "$file"; if declare -F post_upgrade >/dev/null; then post_upgrade; fi)"
    printf "if %s; then\n" "$is_upgrade"
    if [[ -n "$upgrade" ]]; then printf "cat <<'EOT'\n%s\nEOT\n" "$upgrade"; else printf ":\n"; fi
    printf "else\ncat <<'EOT'\n%s\nEOT\nfi\n" "$first"
}

# "a, b, c" from arguments.
comma_list() {
    local list="" item
    for item in "$@"; do list+="${list:+, }$item"; done
    printf '%s' "$list"
}

make_deb() {
    local tree="$work/deb" depends
    rm -rf "${tree:?}"
    cp -a "$pkgdir" "$tree"

    # Licences: `copyright` is the notice followed by the licence text (the
    # AGPL is not among Debian's common licences), the rest stands beside it.
    local lic="$tree/usr/share/licenses/$pkgname" doc="$tree/usr/share/doc/$pkgname"
    mkdir -p "$doc"
    {
        printf '%s\nSource: %s\n\n' "$pkgname $pkgver" "$url"
        cat "$lic/NOTICE"
        printf '\n%s\n\n' "The text of the GNU Affero General Public License, version 3:"
        cat "$lic/LICENSE"
    } > "$doc/copyright"
    rm "$lic/NOTICE" "$lic/LICENSE"
    find "$lic" -mindepth 1 -maxdepth 1 -exec mv -t "$doc" {} +
    rmdir "$lic" "$tree/usr/share/licenses"

    printf '%s (%s) stable; urgency=medium\n\n  * New release, see %s/releases\n\n -- %s  %s\n' \
        "$pkgname" "$pkgver-$pkgrel" "$url" "$maintainer" "$(date -R -u -d "@$epoch")" \
        | gzip -9n > "$doc/changelog.Debian.gz"
    if [[ -f "$root/packaging/deb-rpm/$pkgname.lintian-overrides" ]]; then
        install -Dm644 "$root/packaging/deb-rpm/$pkgname.lintian-overrides" \
            "$tree/usr/share/lintian/overrides/$pkgname"
    fi

    # The library packages, from the binary (dpkg-shlibdeps wants a
    # debian/control), then those of the metadata it did not name.
    mkdir -p "$work/shlibs/debian"
    printf 'Source: %s\n\nPackage: %s\nArchitecture: amd64\n' "$pkgname" "$pkgname" \
        > "$work/shlibs/debian/control"
    depends="$(cd "$work/shlibs" && dpkg-shlibdeps -O "$tree/$binary")"
    depends="${depends#shlibs:Depends=}"
    local item
    for item in "${deb_depends[@]}"; do
        [[ ", $depends," == *", $item,"* || ", $depends" == *", $item ("* ]] || depends+=", $item"
    done

    mkdir "$tree/DEBIAN"
    {
        echo "Package: $pkgname"
        echo "Version: $pkgver-$pkgrel"
        echo "Section: $deb_section"
        echo "Priority: optional"
        echo "Architecture: amd64"
        echo "Maintainer: $maintainer"
        echo "Installed-Size: $(du -k -s --apparent-size --exclude=DEBIAN "$tree" | cut -f1)"
        echo "Homepage: $url"
        echo "Depends: $depends"
        if (( ${#deb_recommends[@]} )); then echo "Recommends: $(comma_list "${deb_recommends[@]}")"; fi
        if (( ${#deb_suggests[@]} )); then echo "Suggests: $(comma_list "${deb_suggests[@]}")"; fi
        echo "Description: $summary"
        sed 's/^/ /' <<< "$description"
    } > "$tree/DEBIAN/control"
    # shellcheck disable=SC2016  # expanded by the maintainer script
    {
        printf '#!/bin/sh\nset -e\n# Prints what to do next; nothing else.\nif [ "$1" = configure ]; then\n'
        hint_script '[ -n "$2" ]' "$startdir/$pkgname.install"
        printf 'fi\n'
    } > "$tree/DEBIAN/postinst"
    (cd "$tree" && find . -path ./DEBIAN -prune -o -type f -printf '%P\0' | LC_ALL=C sort -z \
        | xargs -0 md5sum) > "$tree/DEBIAN/md5sums"
    chmod 755 "$tree/DEBIAN" "$tree/DEBIAN/postinst"
    chmod 644 "$tree/DEBIAN/md5sums" "$tree/DEBIAN/control"

    # xz: every supported release's dpkg reads it.
    SOURCE_DATE_EPOCH="$epoch" dpkg-deb --root-owner-group -Zxz -b "$tree" \
        "$out/${pkgname}_$pkgver-${pkgrel}_amd64.deb"
}

make_rpm() {
    local top="$work/rpm" item
    rm -rf "${top:?}"
    mkdir -p "$top"
    {
        echo "Name: $pkgname"
        echo "Version: $pkgver"
        echo "Release: $pkgrel"
        echo "Summary: $summary"
        echo "License: $rpm_license"
        echo "URL: $url"
        # Linked libraries are found by rpm itself, from the binary.
        for item in "${rpm_requires[@]}"; do echo "Requires: $item"; done
        for item in "${rpm_recommends[@]}"; do echo "Recommends: $item"; done
        for item in "${rpm_suggests[@]}"; do echo "Suggests: $item"; done
        printf '\n%%description\n%s\n' "$description"
        printf '\n%%install\ncp -a "%s/." "%%{buildroot}/"\n' "$pkgdir"
        printf '\n%%post\n'
        # shellcheck disable=SC2016  # expanded by the scriptlet
        hint_script '[ "$1" -gt 1 ]' "$startdir/$pkgname.install"
        # Every file, and the directories that are this package's alone.
        printf '\n%%files\n%%defattr(-,root,root,-)\n'
        (
            cd "$pkgdir"
            find . \( -type f -o -type l \) -printf '/%P\n' | LC_ALL=C sort \
                | sed -E 's|^/usr/share/licenses/.*$|%license "&"|; t; s|^/usr/share/doc/.*$|%doc "&"|; t; s|^.*$|"&"|'
            find . -type d \( -path './opt/*' -o -path "./usr/share/doc/$pkgname*" \
                -o -path "./usr/share/licenses/$pkgname*" \) -printf '%%dir "/%P"\n' | LC_ALL=C sort
        )
    } > "$top/$pkgname.spec"

    # The tree is finished: no stripping, no debug packages, no build-id links
    # (/usr/lib/.build-id). The bundled skills hold scripts for optional use,
    # which must not turn into dependencies.
    SOURCE_DATE_EPOCH="$epoch" rpmbuild -bb --quiet --target x86_64 \
        --define "_topdir $top" \
        --define "_rpmdir $out" \
        --define "_rpmfilename %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm" \
        --define "_buildhost zischt-build" \
        --define "use_source_date_epoch_as_buildtime 1" \
        --define "clamp_mtime_to_source_date_epoch 1" \
        --define "_build_id_links none" \
        --define "debug_package %{nil}" \
        --define "__os_install_post %{nil}" \
        --define "__requires_exclude_from ^/opt/$pkgname/resources/.*$" \
        --define "__provides_exclude_from ^/opt/$pkgname/.*$" \
        --define "_binary_payload w19.zstdio" \
        "$top/$pkgname.spec"
    [[ -f "$out/$pkgname-$pkgver-$pkgrel.x86_64.rpm" ]]
}

make_one() {
    local name="$1"
    local startdir="$root/packaging/$name" work="$work_root/$name"
    local srcdir="$work/src" pkgdir="$work/pkg"
    mkdir -p "$srcdir"
    # The date in the packages: the commit's, or now outside a checkout.
    epoch="$(git -C "$root" log -1 --format=%ct 2>/dev/null || date +%s)"

    # The terminal's PKGBUILD lists every *.patch beside it when it is read.
    find "$srcdir" -maxdepth 1 -name '*.patch' -delete
    if [[ "$name" == zischt ]]; then cp "$root"/patches/*.patch "$srcdir/"; fi
    cp "$startdir/PKGBUILD" "$srcdir/PKGBUILD"
    source "$srcdir/PKGBUILD"
    "metadata_$name"

    if [[ "${ZISCHT_REUSE_BUILD:-0}" != 1 ]]; then
        "stage_$name"
        echo "==> $name $pkgver-$pkgrel: prepare"; (prepare)
        echo "==> $name $pkgver-$pkgrel: build"; (build)
    fi
    echo "==> $name $pkgver-$pkgrel: package"
    rm -rf "${pkgdir:?}"
    mkdir -p "$pkgdir"
    (umask 022; package)
    strip --strip-unneeded -R .comment -R .note "$pkgdir/$binary"
    # Packages of other versions would be released along with these.
    find "$out" -maxdepth 1 -type f \( -name "${pkgname}_*.deb" -o -name "$pkgname-[0-9]*.rpm" \) -delete
    make_deb
    make_rpm
}

for name in "${names[@]}"; do
    # A subshell of its own: a PKGBUILD defines global names. `set -e` stays
    # in force there, because nothing tests its result.
    ( make_one "$name" )
done
ls -l "$out"
