#!/usr/bin/env bash
# Create a Warp Drive rule through the terminal's own Rules pane, then start an
# agent conversation. Run through WARP_UI_SCRIPT of run-headless.sh.
#   UI_RULE_NAME     the rule's name (default e2e-rule)
#   UI_RULE_TEXT     the rule's text (default "Always end answers with RULE-TOKEN-7")
#   UI_RULE_PROMPT   the agent prompt (default "say hello")
set -uo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/ui-drive-lib.sh"
focus_window
open_drive_panel || echo "ui-rules: the Drive panel did not open" >&2
shot rules-0-panel
# "Rules", the second entry of the personal space (after "MCP Servers").
click 88 180
sleep 2
shot rules-1-pane
# The pane's "Add" button (an empty list shows it in the middle).
click 512 579
sleep 1.5
shot rules-2-editor
# The name field has focus; Tab moves to the rule's text.
xdotool type --delay 30 "${UI_RULE_NAME:-e2e-rule}"
key Tab
xdotool type --delay 30 "${UI_RULE_TEXT:-Always end answers with RULE-TOKEN-7}"
sleep 0.5
shot rules-3-typed
# "Save", top right of the pane.
click 700 101
sleep 2
shot rules-4-saved
# The terminal pane on the right; ctrl+shift+Return opens a new agent
# conversation from it.
click 1020 750
sleep 0.5
key ctrl+shift+Return
sleep 1
shot rules-5-agent
xdotool type --delay 30 "${UI_RULE_PROMPT:-say hello}"
key Return
sleep 5
shot rules-6-answered
