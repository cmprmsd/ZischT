#!/usr/bin/env bash
# The `input` phase of e2e-extras.sh: ui-agent-prompt.sh sends the prompt and
# presses the approval keys (one for the command, one for the input written
# to it), then expands the command's block in the agent view so its output
# is on screen. Run through WARP_UI_SCRIPT of run-headless.sh.
#   UI_INPUT_BLOCK_ROW  "x y" of the command row's chevron in the finished
#                       agent view (default "1233 538"), clicked to expand it
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
shot() { "$here/ui-shot.sh" "$1"; }
"$here/ui-agent-prompt.sh"
read -r x y <<<"${UI_INPUT_BLOCK_ROW:-1233 538}"
xdotool mousemove "$x" "$y"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1
sleep 1
shot input-1-block-expanded
