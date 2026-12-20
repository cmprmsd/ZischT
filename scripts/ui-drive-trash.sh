#!/usr/bin/env bash
# For the trash phase of e2e-drive.sh, in the home the create phase used (its
# session is restored: e2e-notebook, e2e-workflow and a terminal pane).
# Trash e2e-workflow and restore it from the Trash view, then trash
# e2e-notebook and delete it forever from the Trash view, taking a screenshot
# after each step. Run through WARP_UI_SCRIPT of run-headless.sh.
# The restored e2e-notebook pane is in editing mode; it is switched to viewing
# before the notebook is trashed (see below).
# Positions are for the 1280x800 window; the Drive list starts with
# "MCP Servers" (y 152) and "Rules" (180), then one row per object (28 apart),
# then the TRASH heading. Inside the Trash view the first entry is at y 187.
set -uo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/ui-drive-lib.sh"
focus_window
shot drive-trash-0-start
open_drive_panel || echo "ui-drive-trash: the Drive panel did not open" >&2
shot drive-trash-1-panel

# Trash e2e-workflow (fourth row): the list keeps three rows, TRASH moves up to 247.
rclick 113 236
sleep 1
shot drive-trash-2-workflow-menu
click 283 346 # Trash
sleep 2
shot drive-trash-3-workflow-trashed

# Restore it from the Trash view.
click 54 247 # TRASH
sleep 1.5
rclick 113 187 # e2e-workflow, the only trashed entry
sleep 1
shot drive-trash-4-trash-menu
click 289 199 # Restore
sleep 2
shot drive-trash-5-restored
click 27 81 # back to Warp Drive
sleep 1.5
shot drive-trash-6-back

# Leave editing mode in the open e2e-notebook pane first (sends
# GiveUpNotebookEditAccess). Trashing a notebook that is being edited sends
# GiveUp and TrashObject at the same time; if GiveUp is answered first, its
# metadata (not trashed) overwrites the terminal's trashed state until the next
# poll or live update, and the notebook is missing from the Trash view.
click 560 97 # the pencil beside "Editing"
sleep 2
shot drive-trash-7-viewing

# Trash e2e-notebook (third row): e2e-workflow moves up to 208, TRASH to 247.
rclick 113 208
sleep 1
shot drive-trash-8-notebook-menu
click 283 269 # Trash
sleep 2
shot drive-trash-9-notebook-trashed

# Delete it forever from the Trash view.
click 54 247 # TRASH
sleep 1.5
rclick 113 187 # e2e-notebook, the only trashed entry
sleep 1
shot drive-trash-10-trash-menu
click 305 223 # Delete forever
sleep 2
shot drive-trash-11-deleted
click 27 81 # back to Warp Drive
sleep 1.5
shot drive-trash-12-final
