#!/usr/bin/env bash
# Type a command into the terminal that records whether the shell inherited
# the shared token. Run through ZISCHT_UI_SCRIPT of run-headless.sh.
set -uo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/names.sh"
out="${ZISCHT_OUT:-/work/build}"
wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
xdotool mousemove 640 740 click 1
sleep 0.5
xdotool type --delay 20 "env | grep -c $TERMINAL_TOKEN_VAR > $out/shell-token-count.txt; echo done >> $out/shell-token-count.txt"
xdotool key Return
sleep 3
