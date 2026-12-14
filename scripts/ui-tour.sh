#!/usr/bin/env bash
# Open the places where account, sharing, team and billing entries would show,
# taking a screenshot of each. Run through WARP_UI_SCRIPT of run-headless.sh.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
shot() { sleep 1.5; "$here/ui-shot.sh" "$1"; }
key() { xdotool key --clearmodifiers "$1"; }

xdotool mousemove 640 400 click 1
shot tour-0-start

# Account avatar menu (top right, left of the window buttons).
xdotool mousemove 1143 17 click 1
shot tour-1-avatar-menu
key Escape

# Command palette, searching for the words that should lead nowhere.
for word in share team billing upgrade "log out" referral; do
    key ctrl+shift+p
    sleep 1
    xdotool type --delay 30 "$word"
    shot "tour-2-palette-${word// /-}"
    key Escape
    sleep 0.5
done

# Settings.
key ctrl+comma
shot tour-3-settings

# Warp Drive panel.
key Escape
key ctrl+shift+backslash
shot tour-4-drive
