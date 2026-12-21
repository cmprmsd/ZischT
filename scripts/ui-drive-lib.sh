# Shared helpers of the ui-drive-*.sh scripts (sourced, not run).
# Positions are for the 1280x800 window on the 1600x1000 virtual display.
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$here/names.sh"
shot() { "$here/ui-shot.sh" "$1"; }
key() { xdotool key "$1"; sleep 0.4; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }
rclick() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 3; sleep 0.1; xdotool mouseup 3; }

# Focuses the terminal window and clicks into it: into the terminal pane, which
# is on the right in every layout these scripts meet (the middle of the window
# can hold a restored workflow pane, whose "Add environment variables" button
# moves under 800 500 once the workflow is trashed).
focus_window() {
    local wid
    wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
    xdotool windowfocus "$wid"
    sleep 0.5
    click 1100 300
    sleep 0.5
}

# True when the left panel shows the "Warp Drive" heading (bright text where
# the heading is drawn; a closed panel leaves that area dark).
drive_panel_shown() {
    local max
    max="$(xwd -root -silent | magick xwd:- -crop 80x16+15+73 -colorspace Gray -format '%[fx:maxima]' info: 2>/dev/null)"
    awk -v m="${max:-0}" 'BEGIN { exit !(m > 0.5) }'
}

# Opens the Drive panel (alt-4 toggles it; a restored session may have it
# open already).
open_drive_panel() {
    drive_panel_shown && return 0
    key alt+4
    sleep 1.5
    drive_panel_shown
}
