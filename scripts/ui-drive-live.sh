#!/usr/bin/env bash
# The terminals of the live, conflict and reconnect phases of e2e-drive.sh. Run
# through ZISCHT_UI_SCRIPT of run-headless.sh, one per terminal, each on its own
# display; they meet through marker files in $UI_LIVE_SYNC (each marker holds
# the UTC time it was written, as in terminal.log).
#   UI_LIVE_ROLE=creator  (live, terminal A) opens the Drive panel, waits for
#                         watcher-ready, creates the notebook e2e-live, writes
#                         created just before typing its title, waits for
#                         watcher-seen, trashes e2e-live from the panel (the
#                         notebook pane still editing it), writes trashed and
#                         waits for watcher-done.
#   UI_LIVE_ROLE=watcher  (live, terminal B) opens the Drive panel, writes
#                         watcher-ready, waits for created, screenshots its
#                         panel 6 s later, writes watcher-seen, waits for
#                         trashed, screenshots 5 s later, writes watcher-done.
#   UI_LIVE_ROLE=editor   (conflict) opens e2e-conflict from the panel (third
#                         row), types a long line into it and, 1 s into the
#                         typing, runs $UI_LIVE_SECOND_WRITER (the other
#                         writer), then screenshots the pane.
#   UI_LIVE_ROLE=holder   (reconnect) opens the Drive panel, writes
#                         <name>-ready and waits for done (the phase restarts
#                         the server meanwhile), then screenshots the panel.
#   UI_LIVE_NAME          name used in screenshots and markers (default the role)
# Positions are for the 1280x800 window, as in ui-drive-create.sh.
set -uo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/ui-drive-lib.sh"
role="${UI_LIVE_ROLE:?UI_LIVE_ROLE}"
name="${UI_LIVE_NAME:-$role}"
sync="${UI_LIVE_SYNC:?UI_LIVE_SYNC}"

mark() { date -u +%Y-%m-%dT%H:%M:%SZ >"$sync/$1"; }
# wait_mark <marker> <seconds>: true once the marker exists.
wait_mark() {
    local i
    for i in $(seq $(($2 * 10))); do
        [[ -e "$sync/$1" ]] && return 0
        sleep 0.1
    done
    echo "ui-drive-live: $name: no $1 after $2 s" >&2
    return 1
}

focus_window
open_drive_panel || echo "ui-drive-live: $name: the Drive panel did not open" >&2
shot "live-$name-0-panel"

case "$role" in
creator)
    wait_mark watcher-ready 120
    click 226 121 # "+" beside PERSONAL
    sleep 1
    click 296 203 # Notebook
    sleep 2
    click 300 124 # title
    sleep 0.5
    # CreateNotebook goes out on the first character of the title.
    mark created
    xdotool type --delay 30 "e2e-live"
    sleep 0.5
    # A create pushed before its answer arrived could show up twice here.
    shot "live-$name-0-title"
    click 400 166 # first line of the body
    sleep 0.5
    xdotool type --delay 30 "e2e live body"
    sleep 5
    # Away from the panel, whose hover card would cover the list.
    xdotool mousemove 1100 300
    sleep 1
    shot "live-$name-1-created"
    wait_mark watcher-seen 60
    # Trash e2e-live (third row) while its pane is still editing it: the terminal
    # sends GiveUpNotebookEditAccess and TrashObject together (finding 14).
    rclick 113 208
    sleep 1
    shot "live-$name-2-menu"
    click 283 269 # Trash
    mark trashed
    sleep 3
    xdotool mousemove 1100 300
    shot "live-$name-3-trashed"
    wait_mark watcher-done 60
    shot "live-$name-4-end"
    ;;
watcher)
    xdotool mousemove 1100 300
    mark watcher-ready
    wait_mark created 120
    sleep 6
    shot "live-$name-1-created"
    mark watcher-seen
    wait_mark trashed 60
    sleep 5
    shot "live-$name-2-trashed"
    mark watcher-done
    ;;
editor)
    click 113 208 # e2e-conflict in the panel
    sleep 2
    xdotool mousemove 1100 300
    shot "live-$name-1-open"
    click 580 166 # right of the first line of the text: the cursor goes to its end
    key End
    key Return
    mark typing
    xdotool type --delay 60 "terminal edit line typed while another writer saves" &
    typer=$!
    sleep 1
    mark second-writer
    bash -c "${UI_LIVE_SECOND_WRITER:?UI_LIVE_SECOND_WRITER}" >"$sync/second-writer.out" 2>&1
    echo $? >"$sync/second-writer.status"
    wait "$typer"
    mark typed
    # The terminal saves after a short pause; its stale save is then rejected.
    sleep 8
    shot "live-$name-2-after"
    ;;
holder)
    xdotool mousemove 1100 300
    mark "$name-ready"
    wait_mark done 400
    shot "live-$name-1-end"
    ;;
*)
    echo "ui-drive-live: unknown role $role" >&2
    exit 2
    ;;
esac
