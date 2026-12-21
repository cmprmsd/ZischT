#!/usr/bin/env bash
# The `helpers-default` phase of e2e-extras.sh: with the default helper
# settings (`[helpers] automatic = false`) running commands sends nothing to
# the provider. Run through ZISCHT_UI_SCRIPT of run-headless.sh: runs `echo
# helper-default-1` (helpers-default-1: no ghost text) and a failing `ls`
# (helpers-default-2: no prompt suggestion banner).
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$here/names.sh"
shot() { "$here/ui-shot.sh" "$1"; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }

wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
click 800 500
sleep 0.5

xdotool type --delay 30 "echo helper-default-1"
xdotool key Return
sleep 5
shot helpers-default-1
xdotool type --delay 30 "ls /nonexistent-default-dir"
xdotool key Return
sleep 6
shot helpers-default-2
