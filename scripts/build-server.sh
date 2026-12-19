#!/usr/bin/env bash
# Test or build the companion server inside the container. Usage: build-server.sh [test|build]
# Run as: scripts/in-container.sh scripts/build-server.sh test
set -euo pipefail
export CARGO_TARGET_DIR=/target/server
cd /work/server
case "${1:-test}" in
    test) exec cargo test --locked ;;
    build) exec cargo build --release --locked ;;
    *) echo "usage: build-server.sh [test|build]" >&2; exit 2 ;;
esac
