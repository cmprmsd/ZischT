#!/usr/bin/env bash
# Build the ZischT terminal from upstream/ inside the container.
# Usage: build-terminal.sh [extra,features]
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/names.sh"
features="release_bundle,gui,nld_classifier_v2${1:+,$1}"
export CARGO_PROFILE_RELEASE_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
export RUSTFLAGS="-C link-arg=-fuse-ld=mold -C symbol-mangling-version=v0"
cd /work/upstream
exec cargo build --release --locked --package warp --bin "$TERMINAL_BIN_NAME" --features "$features"
