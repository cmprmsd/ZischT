#!/usr/bin/env bash
# For the relaunch phase of e2e-drive.sh, in the home the create phase used
# (its session is restored: e2e-notebook, e2e-workflow and a terminal pane).
# Open the Warp Drive panel, open e2e-notebook from it, add the line
# "e2e edit line" at the end of its text, then trash e2e-workflow from its
# context menu, taking a screenshot after each step and one more a few
# seconds later (no "Failed to trash" toast may appear). Run through
# WARP_UI_SCRIPT of run-headless.sh.
set -uo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/ui-drive-lib.sh"
focus_window
shot drive-edit-0-start
open_drive_panel || echo "ui-drive-edit: the Drive panel did not open" >&2
shot drive-edit-1-panel
click 113 208 # e2e-notebook in the panel
sleep 2
shot drive-edit-2-open
click 580 166 # right of the first line of the text: the cursor goes to its end
key End
key Return
xdotool type --delay 30 "e2e edit line"
# Notebook edits are saved after a short pause.
sleep 5
shot drive-edit-3-typed
rclick 113 236 # e2e-workflow in the panel
sleep 1
shot drive-edit-4-menu
click 283 346 # Trash
sleep 2
shot drive-edit-5-trashed
# On an error answer the terminal retries for about 3.5 s, then shows an error
# toast and puts the workflow back: wait past that.
sleep 5
shot drive-edit-6-after-trash
