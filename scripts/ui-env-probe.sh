#!/usr/bin/env bash
# Type a command into the terminal that records whether the shell inherited
# the shared token. Run through WARP_UI_SCRIPT of run-headless.sh.
set -uo pipefail
out="${WARP_OUT:-/work/build}"
wid="$(xdotool search --onlyvisible --class warp | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
xdotool mousemove 640 740 click 1
sleep 0.5
xdotool type --delay 20 "env | grep -c WARP_LOCAL_TOKEN > $out/shell-token-count.txt; echo done >> $out/shell-token-count.txt"
xdotool key Return
sleep 3
