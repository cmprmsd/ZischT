#!/usr/bin/env bash
# Start the terminal on a virtual display, wait, take a screenshot, stop it.
# Run inside the container. Usage: run-headless.sh <seconds> [VAR=value...]
# WARP_UI_SCRIPT: optional script run before the final screenshot, with DISPLAY set.
# Exit 0 if the app was still running at screenshot time, 1 if it had exited.
set -uo pipefail
seconds="${1:?usage: run-headless.sh <seconds> [VAR=value...]}"
shift
bin="${WARP_BIN:-/target/release/warp-oss}"
out="${WARP_OUT:-/work/build}"
home="/tmp/warp-home"
mkdir -p "$out"
rm -rf "$home"
mkdir -p "$home" /tmp/warp-runtime
chmod 700 /tmp/warp-runtime

export DISPLAY=:99
Xvfb :99 -screen 0 1600x1000x24 -nolisten tcp >"$out/xvfb.log" 2>&1 &
xvfb_pid=$!
for _ in $(seq 50); do
    [[ -e /tmp/.X11-unix/X99 ]] && break
    sleep 0.1
done

# Wrapper commands (for example strace) can be supplied through WARP_WRAP.
# shellcheck disable=SC2086
env HOME="$home" XDG_RUNTIME_DIR=/tmp/warp-runtime \
    XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" \
    XDG_STATE_HOME="$home/.local/state" XDG_CACHE_HOME="$home/.cache" \
    WINIT_UNIX_BACKEND=x11 "$@" \
    ${WARP_WRAP:-} "$bin" >"$out/warp-stdout.log" 2>&1 &
app_pid=$!

sleep "$seconds"

# Optional UI steps (xdotool clicks, extra screenshots via scripts/ui-shot.sh).
if [[ -n "${WARP_UI_SCRIPT:-}" ]]; then
    WARP_OUT="$out" bash "$WARP_UI_SCRIPT" || echo "ui script failed" >&2
fi

alive=1
kill -0 "$app_pid" 2>/dev/null && alive=0
xwd -root -silent 2>/dev/null | convert xwd:- "png:$out/screenshot.png" 2>/dev/null

kill "$app_pid" 2>/dev/null
sleep 2
kill -9 "$app_pid" 2>/dev/null
pkill -P $$ -f warp-oss 2>/dev/null
kill "$xvfb_pid" 2>/dev/null

# Collect the app's own log file(s), wherever this build writes them.
: >"$out/warp.log"
find "$home" -name '*.log' -type f -exec cat {} + >>"$out/warp.log" 2>/dev/null
cat "$out/warp-stdout.log" >>"$out/warp.log"
exit "$alive"
