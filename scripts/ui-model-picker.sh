#!/usr/bin/env bash
# Open a new agent conversation, open the model picker from the model chip in
# the agent input, choose another model and send one prompt, taking a
# screenshot after each step. Run through ZISCHT_UI_SCRIPT of run-headless.sh.
#   UI_PICKER_CHIP    x y of the model chip (default 1177 776, the chip in a
#                     1280x800 window)
#   UI_PICKER_KEYS    keys pressed in the open picker to choose the model
#                     (default "Down Return")
#   UI_AGENT_PROMPT   the prompt (default "which model is this")
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$here/names.sh"
shot() { "$here/ui-shot.sh" "$1"; }
key() { xdotool key "$1"; sleep 0.4; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }

wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
click 800 500
sleep 0.5

key ctrl+shift+Return
sleep 1
shot picker-0-input
# shellcheck disable=SC2086
click ${UI_PICKER_CHIP:-1177 776}
sleep 1
shot picker
step=0
for k in ${UI_PICKER_KEYS:-Down Return}; do
    step=$((step + 1))
    key "$k"
    sleep 0.6
    shot "picker-$step-$k"
done
xdotool type --delay 30 "${UI_AGENT_PROMPT:-which model is this}"
key Return
sleep 4
shot picker-done
