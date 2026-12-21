#!/usr/bin/env bash
# Start the terminal on a virtual display, wait, take a screenshot, stop it.
# Run inside the container. Usage: run-headless.sh <seconds> [VAR=value...]
# WARP_UI_SCRIPT: optional script run before the final screenshot, with DISPLAY set.
# WARP_HOME: the terminal's home directory (default /tmp/warp-home, emptied first).
# WARP_KEEP_HOME=1: keep WARP_HOME's contents (only its old *.log files are
#   removed, so warp.log holds this run alone).
# WARP_READ_AS: the user that reads the app's log files at the end (default:
#   the one running this script).
# WARP_DISPLAY: the virtual display's number (default 99). Two runs at once need
#   two numbers; each other number also gets its own XDG_RUNTIME_DIR.
# Exit 0 if the app was still running at screenshot time, 1 if it had exited.
set -uo pipefail
seconds="${1:?usage: run-headless.sh <seconds> [VAR=value...]}"
shift
bin="${WARP_BIN:-/target/release/warp-oss}"
out="${WARP_OUT:-/work/build}"
home="${WARP_HOME:-/tmp/warp-home}"
mkdir -p "$out"
if [[ "${WARP_KEEP_HOME:-0}" == 1 ]]; then
    find "$home" -name '*.log' -type f -delete 2>/dev/null
else
    rm -rf "$home"
fi
display="${WARP_DISPLAY:-99}"
runtime=/tmp/warp-runtime
[[ "$display" == 99 ]] || runtime="/tmp/warp-runtime-$display"
mkdir -p "$home" "$runtime"
chmod 700 "$runtime"

export DISPLAY=":$display"
Xvfb "$DISPLAY" -screen 0 1600x1000x24 -nolisten tcp >"$out/xvfb.log" 2>&1 &
xvfb_pid=$!
for _ in $(seq 50); do
    [[ -e "/tmp/.X11-unix/X$display" ]] && break
    sleep 0.1
done

# Wrapper commands (for example strace) can be supplied through WARP_WRAP.
# shellcheck disable=SC2086
env HOME="$home" XDG_RUNTIME_DIR="$runtime" \
    XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" \
    XDG_STATE_HOME="$home/.local/state" XDG_CACHE_HOME="$home/.cache" \
    WINIT_UNIX_BACKEND=x11 "$@" \
    ${WARP_WRAP:-} "$bin" >"$out/warp-stdout.log" 2>&1 &
app_pid=$!

sleep "$seconds"

# Optional UI steps (xdotool clicks, extra screenshots via scripts/ui-shot.sh).
# Keys pressed before the shell has started can be lost or stall its start, so
# wait up to 60 s more for the app to log that the shell is ready.
if [[ -n "${WARP_UI_SCRIPT:-}" ]]; then
    for _ in $(seq 60); do
        grep -rqsF --include='*.log' 'Received Bootstrapped hook' "$home" && break
        sleep 1
    done
fi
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

# Collect the app's own log file(s), wherever this build writes them. With
# WARP_READ_AS=<user>, as that user (e2e-real.sh: the terminal's user, so a
# file swapped for a link to a file of another process reads nothing).
: >"$out/warp.log"
reader=()
[[ -n "${WARP_READ_AS:-}" ]] && reader=(runuser -u "$WARP_READ_AS" --)
"${reader[@]}" find "$home" -name '*.log' -type f -exec cat {} + >>"$out/warp.log" 2>/dev/null
cat "$out/warp-stdout.log" >>"$out/warp.log"
exit "$alive"
