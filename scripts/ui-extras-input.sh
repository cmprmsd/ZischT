#!/usr/bin/env bash
# The `input` and `input-reject` phases of e2e-extras.sh: ui-agent-prompt.sh
# sends the prompt and approves the command (UI_AGENT_APPROVALS, one key);
# the write to it then waits for approval and its card (client patch 0011)
# is on the screenshot input-0-card. The card's button is clicked, with no
# key pressed:
#   UI_INPUT_CARD        allow (default): click Run; the input is sent, then
#                        the command's row is expanded for the screenshot
#                        input-2-block-expanded.
#                        reject: click Cancel; nothing is sent and the
#                        command keeps waiting. The agent view has no input
#                        while it runs, so its row is expanded, the block
#                        clicked and ctrl+c pressed there (the user stops
#                        it); then UI_INPUT_FOLLOW_UP is typed and sent.
#   UI_INPUT_ALLOW       "x y" of the card's Run button (default "1210 704")
#   UI_INPUT_REJECT      "x y" of the card's Cancel button (default "1113 704")
#   UI_INPUT_BLOCK_ROW   "x y" of the command row's chevron in the finished
#                        agent view (default "1233 538"), clicked to expand it;
#                        "none" skips it
#   UI_INPUT_RUNNING_ROW "x y" of that chevron after a reject (default "1233 680")
#   UI_INPUT_BLOCK       "x y" in the expanded running block (default "600 785")
#   UI_INPUT_FOLLOW_UP   the prompt sent after a reject (default "go on")
# Run through ZISCHT_UI_SCRIPT of run-headless.sh.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
shot() { "$here/ui-shot.sh" "$1"; }
click() { xdotool mousemove "$1" "$2"; sleep 0.3; xdotool mousedown 1; sleep 0.1; xdotool mouseup 1; }
"$here/ui-agent-prompt.sh"
sleep 2
shot input-0-card
case "${UI_INPUT_CARD:-allow}" in
    allow)
        read -r x y <<<"${UI_INPUT_ALLOW:-1210 704}"
        click "$x" "$y"
        sleep 5
        shot input-1-after-click
        if [[ "${UI_INPUT_BLOCK_ROW:-}" != none ]]; then
            read -r x y <<<"${UI_INPUT_BLOCK_ROW:-1233 538}"
            click "$x" "$y"
            sleep 1
            shot input-2-block-expanded
        fi
        ;;
    reject)
        read -r x y <<<"${UI_INPUT_REJECT:-1113 704}"
        click "$x" "$y"
        sleep 3
        shot input-1-after-click
        read -r x y <<<"${UI_INPUT_RUNNING_ROW:-1233 680}"
        click "$x" "$y"
        sleep 2
        read -r x y <<<"${UI_INPUT_BLOCK:-600 785}"
        click "$x" "$y"
        sleep 1
        xdotool key ctrl+c
        sleep 3
        shot input-2-stopped
        xdotool type --delay 30 "${UI_INPUT_FOLLOW_UP:-go on}"
        xdotool key Return
        sleep 5
        shot input-3-follow-up
        ;;
    *) echo "ui-extras-input: unknown UI_INPUT_CARD" >&2; exit 2 ;;
esac
