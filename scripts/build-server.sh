#!/usr/bin/env bash
# Test or build the companion server inside the container. Usage: build-server.sh [test|build]
# Run as: scripts/in-container.sh scripts/build-server.sh test
# `test` runs the whole suite, then the claude-code provider's tests (the
# library's claude_code set and tests/claude_code.rs) a second time with live
# sessions off (ZISCHT_TEST_SESSION_IDLE_SECS=0), so both modes are covered.
# A ZISCHT_TEST_SESSION_IDLE_SECS set by the caller applies to the first run.
set -euo pipefail
export CARGO_TARGET_DIR=/target/server
cd /work/server
case "${1:-test}" in
    test)
        cargo test --locked
        echo "== claude_code tests again with live sessions off (ZISCHT_TEST_SESSION_IDLE_SECS=0) =="
        ZISCHT_TEST_SESSION_IDLE_SECS=0 cargo test --locked --lib claude_code
        ZISCHT_TEST_SESSION_IDLE_SECS=0 exec cargo test --locked --test claude_code
        ;;
    build) exec cargo build --release --locked ;;
    *) echo "usage: build-server.sh [test|build]" >&2; exit 2 ;;
esac
