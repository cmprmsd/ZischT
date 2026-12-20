#!/usr/bin/env bash
# Open the Warp Drive panel and create the workflow e2e-workflow (command
# "echo e2e-workflow-body") and the notebook e2e-notebook (text "e2e notebook
# body"), taking a screenshot after each step. Run through WARP_UI_SCRIPT of
# run-headless.sh. Positions are for the 1280x800 window with the Drive panel
# empty apart from the default "MCP Servers" and "Rules" entries.
set -uo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/ui-drive-lib.sh"
focus_window
shot drive-0-start
open_drive_panel || echo "ui-drive-create: the Drive panel did not open" >&2
shot drive-1-panel

# "+" beside PERSONAL opens the new-object menu.
click 226 121
sleep 1
shot drive-2-menu
click 295 154 # Workflow
sleep 1.5
shot drive-3-workflow-new
click 357 176 # title
xdotool type --delay 30 "e2e-workflow"
sleep 0.5
click 500 262 # command
xdotool type --delay 30 "echo e2e-workflow-body"
sleep 0.5
shot drive-4-workflow-typed
click 705 121 # Create
sleep 2
shot drive-5-workflow-created

click 226 121
sleep 1
click 296 203 # Notebook
sleep 2
shot drive-6-notebook-new
click 300 124 # title
sleep 0.5
xdotool type --delay 30 "e2e-notebook"
sleep 0.5
click 400 166 # first line of the body
sleep 0.5
xdotool type --delay 30 "e2e notebook body"
# Notebook edits are saved after a short pause.
sleep 5
shot drive-7-created
