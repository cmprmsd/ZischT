#!/usr/bin/env bash
# Run a command inside the build container with the repository at /work: the
# Arch container, or with ZISCHT_BUILD_DISTRO=debian the Debian one that builds
# the .deb and .rpm packages (scripts/make-deb-rpm.sh).
# ZISCHT_PASS_ENV: space-separated names of environment variables to pass
# into the container. Each goes as "docker run -e NAME", which takes the value
# from this environment, so a value (a provider key) never appears on a
# command line. Names that are not set here are skipped.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$root/scripts/names.sh"
case "${ZISCHT_BUILD_DISTRO:-arch}" in
    arch) image="$BUILD_IMAGE" dockerfile=Dockerfile.build target_volume="$BUILD_TARGET_VOLUME" ;;
    debian) image="$BUILD_IMAGE_DEB" dockerfile=Dockerfile.build-deb target_volume="$BUILD_TARGET_VOLUME_DEB" ;;
    *) echo "in-container: ZISCHT_BUILD_DISTRO must be arch or debian" >&2; exit 2 ;;
esac

if ! docker image inspect "$image" >/dev/null 2>&1; then
    docker build -t "$image" --build-arg "UID=$(id -u)" \
        -f "$root/docker/$dockerfile" "$root/docker"
fi
pass=()
for name in ${ZISCHT_PASS_ENV:-}; do
    [[ "$name" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]] || { echo "in-container: bad variable name '$name'" >&2; exit 2; }
    [[ -n "${!name+x}" ]] && pass+=(-e "$name")
done
exec docker run --rm --init \
    "${pass[@]}" \
    --cap-add SYS_PTRACE \
    -v "$root:/work" \
    -v "$BUILD_CARGO_VOLUME:/cargo" \
    -v "$target_volume:/target" \
    -w /work \
    "$image" "$@"
