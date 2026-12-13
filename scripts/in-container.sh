#!/usr/bin/env bash
# Run a command inside the Arch build container with the repository at /work.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
image="warp-local-build"

if ! docker image inspect "$image" >/dev/null 2>&1; then
    docker build -t "$image" --build-arg "UID=$(id -u)" \
        -f "$root/docker/Dockerfile.build" "$root/docker"
fi
exec docker run --rm --init \
    --cap-add SYS_PTRACE \
    -v "$root:/work" \
    -v warp-local-cargo:/cargo \
    -v warp-local-target:/target \
    -w /work \
    "$image" "$@"
