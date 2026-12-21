#!/usr/bin/env bash
# Run a command inside the Arch build container with the repository at /work.
# ZISCHT_PASS_ENV: space-separated names of environment variables to pass
# into the container. Each goes as "docker run -e NAME", which takes the value
# from this environment, so a value (a provider key) never appears on a
# command line. Names that are not set here are skipped.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$root/scripts/names.sh"
image="$BUILD_IMAGE"

if ! docker image inspect "$image" >/dev/null 2>&1; then
    docker build -t "$image" --build-arg "UID=$(id -u)" \
        -f "$root/docker/Dockerfile.build" "$root/docker"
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
    -v "$BUILD_TARGET_VOLUME:/target" \
    -w /work \
    "$image" "$@"
