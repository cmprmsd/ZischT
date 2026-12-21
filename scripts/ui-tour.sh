#!/usr/bin/env bash
# Open the places where account, sharing, team and billing entries would show,
# taking a screenshot of each. Run through ZISCHT_UI_SCRIPT of run-headless.sh.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$here/names.sh"
shot() { sleep 1.5; "$here/ui-shot.sh" "$1"; }
key() { xdotool key "$1"; sleep 0.4; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }

# Without a window manager nothing has keyboard focus until we give it.
wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
shot tour-0-start

# Account avatar menu (top right, left of the window buttons).
click 1143 17
shot tour-1-avatar-menu
key Escape

# Command palette, searching for the words that should lead nowhere.
for word in share team billing upgrade "log out" "sign" referral invite account drive privacy; do
    key ctrl+shift+p
    sleep 1
    xdotool type --delay 30 "$word"
    shot "tour-2-palette-${word// /-}"
    key Escape
done

# Settings: default page, then the page list scrolled through the palette.
key ctrl+comma
shot tour-3-settings
key ctrl+shift+p
sleep 1
xdotool type --delay 30 "open settings"
shot tour-3-settings-pages
key Escape

# AI settings page, where subscription and key entry points would show.
key ctrl+shift+p
sleep 1
xdotool type --delay 30 "Open Settings: AI"
sleep 1
key Return
shot tour-3-settings-ai
xdotool mousemove 800 500
for _ in 1 2 3 4 5 6 7 8; do xdotool click 5; done
shot tour-3-settings-ai-scrolled
key Escape

# Drive panel (left panel button, top left).
click 32 17
shot tour-4-left-panel
