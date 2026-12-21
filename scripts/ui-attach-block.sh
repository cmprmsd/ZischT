#!/usr/bin/env bash
# Run a command in the terminal, attach its block to an agent prompt with the
# terminal's own keys and send a prompt. Run through ZISCHT_UI_SCRIPT of run-headless.sh.
#   UI_BLOCK_COMMAND   the command to run (default prints block-token-123, a
#                      token only its output contains)
#   UI_ATTACH_PROMPT   the prompt (default "what did that command print?")
#   UI_SELECT_KEY      key that selects the last block (default ctrl+Up:
#                      "Select previous block", cmdorctrl-up)
#   UI_ATTACH_KEY      key that opens a new agent conversation with the selected
#                      block attached (default ctrl+shift+Return; the input's hint
#                      reads "new /agent conversation with `<command>` attached")
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$here/names.sh"
shot() { "$here/ui-shot.sh" "$1"; }
key() { xdotool key "$1"; sleep 0.6; }

wid="$(xdotool search --onlyvisible --class "$TERMINAL_WM_CLASS" | head -1)"
xdotool windowfocus "$wid"
sleep 0.5
xdotool mousemove 640 740 click 1
sleep 0.5
# $((100+23)): the command line does not contain the token, only its output.
xdotool type --delay 30 "${UI_BLOCK_COMMAND:-echo block-token-\$((100+23))}"
key Return
sleep 2
shot attach-0-ran
key "${UI_SELECT_KEY:-ctrl+Up}"
shot attach-1-selected
key "${UI_ATTACH_KEY:-ctrl+shift+Return}"
sleep 1
shot attach-2-attached
xdotool type --delay 30 "${UI_ATTACH_PROMPT:-what did that command print?}"
sleep 0.5
shot attach-3-typed
key Return
sleep 5
shot attach-4-answered
