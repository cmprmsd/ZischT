#!/usr/bin/env bash
# Build warp-oss from upstream/ inside the container. Usage: build-warp.sh [extra,features]
set -euo pipefail
features="release_bundle,gui,nld_classifier_v2${1:+,$1}"
export CARGO_PROFILE_RELEASE_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
export RUSTFLAGS="-C link-arg=-fuse-ld=mold -C symbol-mangling-version=v0"
cd /work/upstream
exec cargo build --release --locked --package warp --bin warp-oss --features "$features"
