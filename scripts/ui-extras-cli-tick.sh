#!/usr/bin/env bash
# The `cli-tick` phase of e2e-extras.sh: a tick left on a write card that
# went away without Allow must not carry over to the next card (client patch
# 0012). The user runs a command that reads two lines, asks the agent about it
# (ctrl+shift+Return), ticks "Always allow" on the write's card (tick-1),
# makes the card go away with ctrl+c (Refine), types "try again" and gets a
# second card (tick-3, must show the box unticked), clicks the box once
# (tick-4, must show it ticked) and leaves with ctrl+c again (tick-5).
# For each screenshot the box's mean brightness is appended to
# $ZISCHT_OUT/tick-box.txt as "<name> <mean>" (e2e-extras.sh judges it), and the
# terminal's write_to_pty setting and speedbump preference after the last
# ctrl+c to $ZISCHT_OUT/tick-states.txt.
#   UI_TICK_BOX   x,y of the box's centre (default 934,762)
# Run through ZISCHT_UI_SCRIPT of run-headless.sh.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$here/names.sh"
out="${ZISCHT_OUT:-/work/build}"
box="${UI_TICK_BOX:-934,762}"
bx="${box%,*}" by="${box#*,}"
# The pointer is moved off afterwards: a hovered box is lighter.
click() {
    xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1
    sleep 0.2; xdotool mousemove 600 300
}
# shot <name>: a screenshot, and the mean brightness of the box (14x14 pixels
# around its centre, the pointer elsewhere): about 0.13 unticked, about
# 0.37 ticked.
shot() {
    "$here/ui-shot.sh" "$1"
    local mean
    mean="$(magick "$out/$1.png" -crop "14x14+$((bx - 7))+$((by - 7))" -colorspace gray \
        -format '%[fx:mean]' info:)"
    echo "$1 $mean" >>"$out/tick-box.txt"
}
rm -f "$out/tick-box.txt" "$out/tick-states.txt" /tmp/zischt-cli-e2e.out

wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
click 800 500
sleep 0.5
xdotool type --delay 30 "sh -c 'read x; echo got-\$x; read y; echo got-\$y; echo \"\$x-\$y\" >/tmp/zischt-cli-e2e.out'"
xdotool key Return
sleep 3
xdotool key ctrl+shift+Return
sleep 2
xdotool type --delay 30 "answer the prompts of the command"
xdotool key Return
sleep 6
shot tick-0-card
click "$bx" "$by"
sleep 1
shot tick-1-ticked
xdotool key ctrl+c
sleep 3
shot tick-2-card-gone
xdotool type --delay 30 "try again"
xdotool key Return
sleep 6
shot tick-3-second-card
click "$bx" "$by"
sleep 1
shot tick-4-clicked-once
xdotool key ctrl+c
sleep 3
shot tick-5-card-gone
{
    state=absent; [[ -e /tmp/zischt-cli-e2e.out ]] && state=present
    echo "command output file: $state"
    grep -h 'write_to_pty' "${ZISCHT_HOME:-/tmp/zischt-home}/.config/$TERMINAL_XDG_NAME/settings.toml" 2>/dev/null \
        || echo "settings.toml: no write_to_pty"
    grep -o '"ShouldShowAgentModeWriteToPtySpeedbump"[^,}]*' \
        "${ZISCHT_HOME:-/tmp/zischt-home}/.config/$TERMINAL_XDG_NAME/user_preferences.json" 2>/dev/null \
        || echo "ShouldShowAgentModeWriteToPtySpeedbump: not set"
} >"$out/tick-states.txt"
